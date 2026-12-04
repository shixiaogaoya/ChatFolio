//! `add-chat-viewer` 桌面只读聊天浏览状态管理、脱敏 DTO 映射、并发守卫与受控媒体懒解码服务。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_crypto::{KeySet, WalPatchRecoveryReport, recover_pending_wal_patches};
use chatfolio_core_db::{
    AccountBinding, AccountDb, AttachmentCategory, CardCategory, ContactInfo, EmoticonRecord,
    ForwardedItem, HardlinkAttachment, InfoCard, MessageKind, ParsedContent, RichMessageRecord,
    SessionKind, TimelineCursor, read_account_self_avatar,
};
use chatfolio_core_key::{
    VaultMetadata, read_vault_metadata_and_media_keys, validate_account_id,
};
use chatfolio_core_media::{
    AccountMediaCache, DecodeOutcome, EmoticonKeySpec, V2_HEADER_PREFIX, V2ImageKeySpec,
    WXAM_HEADER_PREFIX, WxamDecodeOptions, WxamOutputFormat, detect_plaintext_image_format,
    effective_wxam_output_format, find_kvcomm_statistic_files,
    resolve_and_verify_emoticon_key_with_fallback, resolve_and_verify_v2_key,
};

static SAVE_MEDIA_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static VIDEO_STREAM_TOKEN_SEQ: AtomicU64 = AtomicU64::new(0);

const MAX_VIDEO_STREAM_TOKENS: usize = 64;
const VIDEO_STREAM_MAX_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
const VIDEO_FULL_GET_MAX_BYTES: u64 = 32 * 1024 * 1024;
use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigPaths, GlobalConfig};
use crate::error::AppError;
use crate::ffmpeg::{self, EffectiveFfmpeg, FfmpegSource};

/// 后端图片/`WxAM`/`SILK` 解码默认并发上限。
pub const DEFAULT_DECODE_CONCURRENCY: usize = 3;

/// 单页消息查询最小条数。
pub const MIN_MESSAGE_PAGE_LIMIT: usize = 1;

/// 单页消息查询最大条数。
pub const MAX_MESSAGE_PAGE_LIMIT: usize = 200;

const IMAGE_CACHE_EXTENSIONS: &[&str] = &["jpg", "png", "gif", "webp", "bmp"];
const MAX_EMOJI_CACHE_MONTH_SCAN: usize = 24;
const EMOJI_LOCAL_SUBDIRS: &[&str] = &[
    "FileStorage/CustomEmotion",
    "msg/emoticon",
    "msg/emoji",
    "FileStorage/Cache",
];
const VOICE_LOCAL_SUBDIRS: &[&str] = &[
    "msg/voice",
    "FileStorage/Voice",
    "FileStorage/Audio",
];

// ---------------------------------------------------------------------------
// 1. 后端有界解码并发限流器（纯标准库 Mutex + Condvar，无外部依赖）
// ---------------------------------------------------------------------------

/// 基于 `std::sync::{Mutex, Condvar}` 的有界媒体解码并发限流器。
#[derive(Clone)]
pub struct DecodeConcurrencyLimiter {
    inner: Arc<DecodeLimiterInner>,
}

struct DecodeLimiterInner {
    max_permits: usize,
    active: Mutex<usize>,
    cv: Condvar,
}

/// `RAII` 媒体解码并发许可守卫，析构时自动归还许可并唤醒等待线程。
pub struct DecodeConcurrencyGuard {
    inner: Arc<DecodeLimiterInner>,
}

impl Default for DecodeConcurrencyLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_DECODE_CONCURRENCY)
    }
}

impl DecodeConcurrencyLimiter {
    /// 构造最大并发数为 `max_permits`（下限为 `1`）的限流器。
    #[must_use]
    pub fn new(max_permits: usize) -> Self {
        Self {
            inner: Arc::new(DecodeLimiterInner {
                max_permits: max_permits.max(1),
                active: Mutex::new(0),
                cv: Condvar::new(),
            }),
        }
    }

    /// 阻塞直到获得一个解码并发许可并返回 `RAII` 守卫。
    #[must_use]
    pub fn acquire(&self) -> DecodeConcurrencyGuard {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *active >= self.inner.max_permits {
            active = self
                .inner
                .cv
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *active += 1;
        DecodeConcurrencyGuard {
            inner: Arc::clone(&self.inner),
        }
    }

    /// 返回当前正在执行中的解码任务数。
    #[must_use]
    pub fn active_count(&self) -> usize {
        *self
            .inner
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 返回允许的最大解码并发数。
    #[must_use]
    pub fn max_permits(&self) -> usize {
        self.inner.max_permits
    }
}

impl Drop for DecodeConcurrencyGuard {
    fn drop(&mut self) {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active = active.saturating_sub(1);
        self.inner.cv.notify_one();
    }
}

// ---------------------------------------------------------------------------
// 2. 短持锁 ViewerState、按账号 ACCOUNT_BUSY 写锁与在途读排空
// ---------------------------------------------------------------------------

struct ViewerSession {
    account_id: String,
    wxid: String,
    workspace_dir: PathBuf,
    db: AccountDb,
    media_cache: AccountMediaCache,
    source_account_dir: Option<PathBuf>,
    ffmpeg_path: Option<PathBuf>,
    ffmpeg_source: FfmpegSource,
    system_kvcomm_roots: Vec<PathBuf>,
    verified_v2_key: Option<V2ImageKeySpec>,
    verified_emoticon_key: Option<EmoticonKeySpec>,
    has_vault_v2_key: bool,
    has_vault_emoticon_key: bool,
    has_kvcomm_files: bool,
}

#[derive(Clone)]
struct SessionHandle {
    account_id: String,
    wxid: String,
    workspace_dir: PathBuf,
    db: AccountDb,
    media_cache: AccountMediaCache,
    source_account_dir: Option<PathBuf>,
    ffmpeg_path: Option<PathBuf>,
    ffmpeg_source: FfmpegSource,
    system_kvcomm_roots: Vec<PathBuf>,
    verified_v2_key: Option<V2ImageKeySpec>,
    verified_emoticon_key: Option<EmoticonKeySpec>,
    has_vault_v2_key: bool,
    has_vault_emoticon_key: bool,
    has_kvcomm_files: bool,
}

impl ViewerSession {
    fn to_handle(&self) -> SessionHandle {
        SessionHandle {
            account_id: self.account_id.clone(),
            wxid: self.wxid.clone(),
            workspace_dir: self.workspace_dir.clone(),
            db: self.db.clone(),
            media_cache: self.media_cache.clone(),
            source_account_dir: self.source_account_dir.clone(),
            ffmpeg_path: self.ffmpeg_path.clone(),
            ffmpeg_source: self.ffmpeg_source,
            system_kvcomm_roots: self.system_kvcomm_roots.clone(),
            verified_v2_key: self.verified_v2_key.clone(),
            verified_emoticon_key: self.verified_emoticon_key.clone(),
            has_vault_v2_key: self.has_vault_v2_key,
            has_vault_emoticon_key: self.has_vault_emoticon_key,
            has_kvcomm_files: self.has_kvcomm_files,
        }
    }

    fn matches(
        &self,
        account_id: &str,
        workspace_dir: &Path,
        ffmpeg_path: Option<&Path>,
        ffmpeg_source: FfmpegSource,
        system_kvcomm_roots: &[PathBuf],
    ) -> bool {
        self.account_id == account_id
            && self.workspace_dir == workspace_dir
            && self.ffmpeg_path.as_deref() == ffmpeg_path
            && self.ffmpeg_source == ffmpeg_source
            && self.system_kvcomm_roots == system_kvcomm_roots
    }
}

#[derive(Clone)]
struct VideoStreamEntry {
    account_id: String,
    file_path: PathBuf,
    allowed_root: Option<PathBuf>,
    mime_type: &'static str,
}

#[derive(Default)]
struct VideoStreamRegistry {
    entries: HashMap<String, VideoStreamEntry>,
    order: VecDeque<String>,
}

impl VideoStreamRegistry {
    fn insert(&mut self, entry: VideoStreamEntry) -> String {
        while self.entries.len() >= MAX_VIDEO_STREAM_TOKENS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        let seq = VIDEO_STREAM_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u128, |d| d.as_nanos());
        let seed = format!(
            "{pid}:{seq}:{nanos}:{}:{}",
            entry.account_id,
            entry.file_path.display()
        );
        let full_hash = AccountMediaCache::sha256_hex(seed.as_bytes());
        let token = full_hash[..32.min(full_hash.len())].to_owned();
        self.order.push_back(token.clone());
        self.entries.insert(token.clone(), entry);
        token
    }

    fn get(&self, token: &str) -> Option<VideoStreamEntry> {
        self.entries.get(token).cloned()
    }

    fn remove_account(&mut self, account_id: &str) {
        self.entries
            .retain(|_, entry| entry.account_id != account_id);
        let entries = &self.entries;
        self.order.retain(|token| entries.contains_key(token));
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[derive(Default)]
struct ViewerStateInner {
    session: Option<ViewerSession>,
    busy_accounts: HashSet<String>,
    active_readers: HashMap<String, usize>,
    video_streams: VideoStreamRegistry,
}

struct ViewerStateShared {
    mutex: Mutex<ViewerStateInner>,
    cv: Condvar,
    patch_recovery_mutex: Mutex<()>,
}

#[derive(Clone, Default)]
enum FfmpegExeDirPolicy {
    #[default]
    HostExeDir,
    #[cfg(test)]
    Override(Option<PathBuf>),
    #[cfg(test)]
    OverrideWithPath {
        exe_dir: Option<PathBuf>,
        path_env: Option<std::ffi::OsString>,
    },
}

/// 桌面宿主托管的只读聊天浏览状态（短持锁 + 按账号读写防锁 + 有界媒体解码并发）。
#[derive(Clone)]
pub struct ViewerState {
    shared: Arc<ViewerStateShared>,
    decode_limiter: DecodeConcurrencyLimiter,
    custom_system_kvcomm_roots: Option<Vec<PathBuf>>,
    ffmpeg_exe_dir_policy: FfmpegExeDirPolicy,
}

impl Default for ViewerState {
    fn default() -> Self {
        Self::with_decode_concurrency(DEFAULT_DECODE_CONCURRENCY)
    }
}

/// 按账号隔离的只读浏览 `RAII` 守卫（析构时自动递减计数并在归零时唤醒等待写锁）。
pub struct AccountReadGuard {
    shared: Arc<ViewerStateShared>,
    account_id: String,
}

impl core::fmt::Debug for AccountReadGuard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AccountReadGuard")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Drop for AccountReadGuard {
    fn drop(&mut self) {
        let mut guard = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let became_zero = match guard.active_readers.get_mut(&self.account_id) {
            Some(count) => {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.active_readers.remove(&self.account_id);
                    true
                } else {
                    false
                }
            }
            None => false,
        };
        if became_zero {
            self.shared.cv.notify_all();
        }
    }
}

/// 按账号隔离的排他写入 `RAII` 守卫（持有期间阻止该账号一切浏览与重入解密，析构自动释放）。
pub struct AccountWriteGuard {
    shared: Arc<ViewerStateShared>,
    account_id: String,
}

impl core::fmt::Debug for AccountWriteGuard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AccountWriteGuard")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Drop for AccountWriteGuard {
    fn drop(&mut self) {
        let mut guard = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.busy_accounts.remove(&self.account_id);
        self.shared.cv.notify_all();
    }
}

/// 实时同步瞬时切库专用 `RAII` 守卫（持有期间阻塞目标账号只读访问与重入写锁，但显式保留 `video_streams` 令牌）。
pub struct LiveSwapGuard {
    shared: Arc<ViewerStateShared>,
    account_id: String,
}

impl core::fmt::Debug for LiveSwapGuard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LiveSwapGuard")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Drop for LiveSwapGuard {
    fn drop(&mut self) {
        let mut guard = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.busy_accounts.remove(&self.account_id);
        self.shared.cv.notify_all();
    }
}

impl ViewerState {
    /// 构造指定解码并发上限的 [`ViewerState`]。
    #[must_use]
    pub fn with_decode_concurrency(max_decode_permits: usize) -> Self {
        Self {
            shared: Arc::new(ViewerStateShared {
                mutex: Mutex::new(ViewerStateInner::default()),
                cv: Condvar::new(),
                patch_recovery_mutex: Mutex::new(()),
            }),
            decode_limiter: DecodeConcurrencyLimiter::new(max_decode_permits),
            custom_system_kvcomm_roots: None,
            ffmpeg_exe_dir_policy: FfmpegExeDirPolicy::HostExeDir,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_system_kvcomm_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            shared: Arc::new(ViewerStateShared {
                mutex: Mutex::new(ViewerStateInner::default()),
                cv: Condvar::new(),
                patch_recovery_mutex: Mutex::new(()),
            }),
            decode_limiter: DecodeConcurrencyLimiter::new(DEFAULT_DECODE_CONCURRENCY),
            custom_system_kvcomm_roots: Some(roots),
            ffmpeg_exe_dir_policy: FfmpegExeDirPolicy::HostExeDir,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_ffmpeg_exe_dir(exe_dir: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::new(ViewerStateShared {
                mutex: Mutex::new(ViewerStateInner::default()),
                cv: Condvar::new(),
                patch_recovery_mutex: Mutex::new(()),
            }),
            decode_limiter: DecodeConcurrencyLimiter::new(DEFAULT_DECODE_CONCURRENCY),
            custom_system_kvcomm_roots: None,
            ffmpeg_exe_dir_policy: FfmpegExeDirPolicy::Override(exe_dir),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_ffmpeg_sources(
        exe_dir: Option<PathBuf>,
        path_env: Option<std::ffi::OsString>,
    ) -> Self {
        Self {
            shared: Arc::new(ViewerStateShared {
                mutex: Mutex::new(ViewerStateInner::default()),
                cv: Condvar::new(),
                patch_recovery_mutex: Mutex::new(()),
            }),
            decode_limiter: DecodeConcurrencyLimiter::new(DEFAULT_DECODE_CONCURRENCY),
            custom_system_kvcomm_roots: None,
            ffmpeg_exe_dir_policy: FfmpegExeDirPolicy::OverrideWithPath { exe_dir, path_env },
        }
    }

    pub(crate) fn resolve_effective_ffmpeg(
        &self,
        configured_path: Option<&str>,
    ) -> EffectiveFfmpeg {
        match &self.ffmpeg_exe_dir_policy {
            #[cfg(not(test))]
            FfmpegExeDirPolicy::HostExeDir => ffmpeg::resolve_effective_ffmpeg(configured_path),
            #[cfg(test)]
            FfmpegExeDirPolicy::HostExeDir => ffmpeg::resolve_effective_ffmpeg_with_exe_dir(
                configured_path,
                ffmpeg::current_exe_dir().as_deref(),
            ),
            #[cfg(test)]
            FfmpegExeDirPolicy::Override(exe_dir_override) => {
                ffmpeg::resolve_effective_ffmpeg_with_exe_dir(
                    configured_path,
                    exe_dir_override.as_deref(),
                )
            }
            #[cfg(test)]
            FfmpegExeDirPolicy::OverrideWithPath { exe_dir, path_env } => {
                ffmpeg::resolve_effective_ffmpeg_with_sources(
                    configured_path,
                    exe_dir.as_deref(),
                    path_env.as_deref(),
                )
            }
        }
    }

    pub(crate) fn resolve_system_kvcomm_roots(&self, allow_system_env: bool) -> Vec<PathBuf> {
        if let Some(roots) = &self.custom_system_kvcomm_roots {
            return roots.clone();
        }
        if allow_system_env {
            default_system_xwechat_roots()
        } else {
            Vec::new()
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, ViewerStateInner> {
        self.shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 尝试获取目标账号的只读守卫（非阻塞检查；若该账号正在执行解密则返回 `None`）。
    #[must_use]
    pub fn try_acquire_read_guard(&self, account_id: &str) -> Option<AccountReadGuard> {
        let mut guard = self.lock_inner();
        if guard.busy_accounts.contains(account_id) {
            return None;
        }
        *guard
            .active_readers
            .entry(account_id.to_owned())
            .or_insert(0) += 1;
        Some(AccountReadGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        })
    }

    /// 获取目标账号的只读守卫；若该账号正在执行解密则返回 `ACCOUNT_BUSY`。
    pub fn acquire_read_guard(&self, account_id: &str) -> Result<AccountReadGuard, AppError> {
        let mut guard = self.lock_inner();
        if guard.busy_accounts.contains(account_id) {
            return Err(AppError::account_busy());
        }
        *guard
            .active_readers
            .entry(account_id.to_owned())
            .or_insert(0) += 1;
        Ok(AccountReadGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        })
    }

    /// 获取目标账号的排他写守卫：
    /// 1. 若目标账号已忙碌（重入解密），立即返回 `ACCOUNT_BUSY`；
    /// 2. 标记目标账号忙碌并清空该账号关联的视频流令牌后经 `Condvar` 等待在途只读请求归零；
    /// 3. 显式调用 `AccountDb::close_connections()` 并释放对应 `ViewerSession` 后返回守卫。
    pub fn acquire_write_guard(&self, account_id: &str) -> Result<AccountWriteGuard, AppError> {
        let mut guard = self.lock_inner();
        if guard.busy_accounts.contains(account_id) {
            return Err(AppError::account_busy());
        }
        guard.busy_accounts.insert(account_id.to_owned());
        guard.video_streams.remove_account(account_id);
        // 立刻构造 RAII 守卫，确保后续即使在等待阶段发生意外 unwind 也会清理 busy_accounts。
        let write_guard = AccountWriteGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        };

        while guard.active_readers.get(account_id).copied().unwrap_or(0) > 0 {
            guard = self
                .shared
                .cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let old_session = if guard
            .session
            .as_ref()
            .is_some_and(|session| session.account_id == account_id)
        {
            guard.session.take()
        } else {
            None
        };
        drop(guard);

        if let Some(session) = old_session {
            session.db.close_connections();
            drop(session);
        }

        Ok(write_guard)
    }

    /// 非侵入式尝试获取目标账号的实时切库守卫：
    /// 1. 若目标账号正在执行手动解密、全量同步或清理缓存（`busy_accounts` 忙碌），直接返回 `Ok(None)` 让步；
    /// 2. 否则标记 `busy_accounts`、**显式保留 `video_streams` 令牌注册表**，等待在途只读请求归零；
    /// 3. 仅关闭并释放 `ViewerSession` 中的 `AccountDb` 连接句柄后返回 `Ok(Some(LiveSwapGuard))`。
    pub fn try_acquire_live_swap_guard(
        &self,
        account_id: &str,
    ) -> Result<Option<LiveSwapGuard>, AppError> {
        validate_account_id(account_id)?;
        let mut guard = self.lock_inner();
        if guard.busy_accounts.contains(account_id) {
            return Ok(None);
        }
        guard.busy_accounts.insert(account_id.to_owned());
        // 立刻构造 RAII 守卫，确保后续即使在等待阶段发生 unwind 也能清理 busy_accounts。
        let swap_guard = LiveSwapGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        };

        while guard.active_readers.get(account_id).copied().unwrap_or(0) > 0 {
            guard = self
                .shared
                .cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let old_session = if guard
            .session
            .as_ref()
            .is_some_and(|session| session.account_id == account_id)
        {
            guard.session.take()
        } else {
            None
        };
        drop(guard);

        if let Some(session) = old_session {
            session.db.close_connections();
            drop(session);
        }

        Ok(Some(swap_guard))
    }

    /// 显式失效并关闭当前缓存的 `ViewerSession` 底层只读 `SQLite` 连接（会等待该会话对应账号的在途只读请求归零）。
    pub fn invalidate_all(&self) {
        let old_session = {
            let mut guard = self.lock_inner();
            guard.video_streams.clear();
            let taken = guard.session.take();
            if let Some(ref session) = taken {
                let account_id = session.account_id.clone();
                while guard.active_readers.get(&account_id).copied().unwrap_or(0) > 0 {
                    guard = self
                        .shared
                        .cv
                        .wait(guard)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
            taken
        };
        if let Some(session) = old_session {
            session.db.close_connections();
            drop(session);
        }
    }

    /// 显式失效并关闭指定账号的 `ViewerSession` 底层只读 `SQLite` 连接（会等待该账号在途只读请求归零）。
    pub fn invalidate_account(&self, account_id: &str) {
        let old_session = {
            let mut guard = self.lock_inner();
            guard.video_streams.remove_account(account_id);
            let taken = if guard
                .session
                .as_ref()
                .is_some_and(|session| session.account_id == account_id)
            {
                guard.session.take()
            } else {
                None
            };
            if taken.is_some() {
                while guard.active_readers.get(account_id).copied().unwrap_or(0) > 0 {
                    guard = self
                        .shared
                        .cv
                        .wait(guard)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
            taken
        };
        if let Some(session) = old_session {
            session.db.close_connections();
            drop(session);
        }
    }

    fn register_video_stream_token(&self, entry: VideoStreamEntry) -> String {
        let mut guard = self.lock_inner();
        guard.video_streams.insert(entry)
    }

    fn lookup_video_stream_token(&self, token: &str) -> Option<VideoStreamEntry> {
        let guard = self.lock_inner();
        guard.video_streams.get(token)
    }

    /// 获取一个受控媒体解码并发许可。
    #[must_use]
    pub fn acquire_decode_permit(&self) -> DecodeConcurrencyGuard {
        self.decode_limiter.acquire()
    }

    /// 返回解码并发限流器引用（供状态检查与单元测试使用）。
    #[must_use]
    pub const fn decode_limiter(&self) -> &DecodeConcurrencyLimiter {
        &self.decode_limiter
    }

    /// 短持锁回写通过真实样本验真的 `V2ImageKeySpec` 至当前会话内存缓存。
    fn cache_verified_v2_key(
        &self,
        account_id: &str,
        workspace_dir: &Path,
        verified_key: V2ImageKeySpec,
    ) {
        if !verified_key.is_sample_verified() {
            return;
        }
        let mut guard = self.lock_inner();
        if let Some(session) = guard.session.as_mut()
            && session.account_id == account_id
            && session.workspace_dir == workspace_dir
        {
            session.verified_v2_key = Some(verified_key);
        }
    }

    /// 短持锁读取当前会话内存中已验真的 `EmoticonKeySpec`（供同请求链路复用，避免重复扫描 `kvcomm`）。
    fn cached_verified_emoticon_key(
        &self,
        account_id: &str,
        workspace_dir: &Path,
    ) -> Option<EmoticonKeySpec> {
        let guard = self.lock_inner();
        guard
            .session
            .as_ref()
            .filter(|session| {
                session.account_id == account_id && session.workspace_dir == workspace_dir
            })
            .and_then(|session| session.verified_emoticon_key.as_ref())
            .filter(|spec| spec.is_sample_verified())
            .cloned()
    }

    /// 短持锁回写通过真实样本验真的 `EmoticonKeySpec` 至当前会话内存缓存。
    fn cache_verified_emoticon_key(
        &self,
        account_id: &str,
        workspace_dir: &Path,
        verified_key: EmoticonKeySpec,
    ) {
        if !verified_key.is_sample_verified() {
            return;
        }
        let mut guard = self.lock_inner();
        if let Some(session) = guard.session.as_mut()
            && session.account_id == account_id
            && session.workspace_dir == workspace_dir
        {
            session.verified_emoticon_key = Some(verified_key);
        }
    }

    /// 返回当前是否缓存有活跃 `ViewerSession`（主要用于单元测试验证句柄释放）。
    #[must_use]
    pub fn has_cached_session(&self) -> bool {
        self.lock_inner().session.is_some()
    }

    /// 返回目标账号当前的在途只读请求计数。
    #[must_use]
    pub fn active_reader_count(&self, account_id: &str) -> usize {
        self.lock_inner()
            .active_readers
            .get(account_id)
            .copied()
            .unwrap_or(0)
    }

    /// 返回目标账号当前是否处于写入忙碌状态。
    #[must_use]
    pub fn is_account_busy(&self, account_id: &str) -> bool {
        self.lock_inner().busy_accounts.contains(account_id)
    }

    /// 串行化执行目标明文库目录的 `.cfpatch` / `.cfpatch.tmp` 崩断自愈恢复（不持有 `shared.mutex`，绝不与读写守卫死锁）。
    pub(crate) fn recover_wal_patches(
        &self,
        db_dir: &Path,
    ) -> Result<WalPatchRecoveryReport, AppError> {
        let _recovery_guard = self
            .shared
            .patch_recovery_mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(recover_pending_wal_patches(db_dir)?)
    }
}

/// 校验并保存 `GlobalConfig`（保持 `Result<GlobalConfig, String>` 既有签名兼容），
/// 并在 `workspace_dir`、`active_account_id` 或 `ffmpeg_path` 发生变化时失效旧 `ViewerSession`。
pub fn save_global_config_with_viewer(
    config: GlobalConfig,
    viewer: &ViewerState,
) -> Result<GlobalConfig, String> {
    let paths = config::resolve_config_paths()?;
    save_global_config_with_paths_and_viewer(&paths, config, viewer)
}

/// 使用指定 [`ConfigPaths`] 保存 `GlobalConfig` 并在关键配置变更时失效 `ViewerState`。
pub fn save_global_config_with_paths_and_viewer(
    paths: &ConfigPaths,
    config: GlobalConfig,
    viewer: &ViewerState,
) -> Result<GlobalConfig, String> {
    let previous = config::load_global_config_with_paths(paths).ok();
    let saved = config::save_global_config_with_paths(paths, config)?;
    let should_invalidate = previous.as_ref().is_none_or(|old| {
        old.workspace_dir != saved.workspace_dir
            || old.active_account_id != saved.active_account_id
            || old.ffmpeg_path != saved.ffmpeg_path
    });
    if should_invalidate {
        viewer.invalidate_all();
    }
    Ok(saved)
}

// ---------------------------------------------------------------------------
// 3. 前端浏览与受控媒体 IPC DTO（与 design.md 和 src/lib/tauri.ts 1:1 严格对齐）
// ---------------------------------------------------------------------------

/// 当前激活账号浏览上下文摘要 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct ViewerAccountContextDto {
    pub account_id: String,
    pub wxid: String,
    pub display_name: String,
    pub message_shard_count: usize,
    pub has_session_db: bool,
    pub has_contact_db: bool,
    pub has_head_image_db: bool,
    pub has_hardlink_db: bool,
    pub has_emoticon_db: bool,
    pub has_media_shards: bool,
    pub has_v2_media_key: bool,
    pub has_emoticon_key: bool,
    pub has_ffmpeg_configured: bool,
    pub ffmpeg_source: FfmpegSource,
}

/// 聊天会话列表条目 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerSessionDto {
    pub session_id: String,
    pub title: String,
    pub is_group: bool,
    pub last_timestamp: i64,
    pub last_message_preview: Option<String>,
    pub has_avatar: bool,
    pub is_folded: bool,
    pub session_kind: SessionKind,
    pub unread_count: u32,
}

/// 倒序分页查询会话消息入参。
#[derive(Debug, Clone, Deserialize)]
pub struct GetSessionMessagesInput {
    pub session_id: String,
    pub before: Option<TimelineCursor>,
    pub limit: usize,
}

/// 只读信息卡片类别（与前端 `ViewerInfoCardCategory` 严格对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerInfoCardCategory {
    RedPacket,
    Transfer,
    Call,
    Location,
    MiniProgram,
    Link,
    File,
    Emoji,
    Unknown,
}

impl From<CardCategory> for ViewerInfoCardCategory {
    fn from(value: CardCategory) -> Self {
        match value {
            CardCategory::RedPacket => Self::RedPacket,
            CardCategory::Transfer => Self::Transfer,
            CardCategory::Call => Self::Call,
            CardCategory::Location => Self::Location,
            CardCategory::MiniProgram => Self::MiniProgram,
            CardCategory::Link => Self::Link,
            CardCategory::File => Self::File,
            CardCategory::Emoji => Self::Emoji,
            CardCategory::Unknown => Self::Unknown,
        }
    }
}

/// 脱敏只读信息卡片 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerInfoCardDto {
    pub category: ViewerInfoCardCategory,
    pub title: String,
    pub subtitle: Option<String>,
    pub details: Vec<(String, String)>,
}

impl From<InfoCard> for ViewerInfoCardDto {
    fn from(card: InfoCard) -> Self {
        Self {
            category: card.category.into(),
            title: card.title,
            subtitle: card.subtitle,
            details: card.details,
        }
    }
}

/// 前端统一消息种类枚举（与 `ViewerMessageKind` 16 分支严格对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerMessageKind {
    Text,
    Image,
    Voice,
    Video,
    File,
    Link,
    Quote,
    MergedForward,
    System,
    Emoji,
    RedPacket,
    Transfer,
    Call,
    Location,
    MiniProgram,
    Unknown,
}

impl From<MessageKind> for ViewerMessageKind {
    fn from(value: MessageKind) -> Self {
        match value {
            MessageKind::Text => Self::Text,
            MessageKind::Image => Self::Image,
            MessageKind::Voice => Self::Voice,
            MessageKind::Video => Self::Video,
            MessageKind::File => Self::File,
            MessageKind::Link => Self::Link,
            MessageKind::Quote => Self::Quote,
            MessageKind::MergedForward => Self::MergedForward,
            MessageKind::System => Self::System,
            MessageKind::Emoji => Self::Emoji,
            MessageKind::RedPacket => Self::RedPacket,
            MessageKind::Transfer => Self::Transfer,
            MessageKind::Call => Self::Call,
            MessageKind::Location => Self::Location,
            MessageKind::MiniProgram => Self::MiniProgram,
            MessageKind::Unknown(_) => Self::Unknown,
        }
    }
}

/// 合并转发递归子消息 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerForwardedItemDto {
    pub sender_name: String,
    pub timestamp_label: String,
    pub data_type: i32,
    pub kind: ViewerMessageKind,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_md5: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb_md5: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_ext: Option<String>,
    pub children: Vec<ViewerForwardedItemDto>,
}

impl From<ForwardedItem> for ViewerForwardedItemDto {
    fn from(item: ForwardedItem) -> Self {
        Self {
            sender_name: item.sender_name,
            timestamp_label: item.timestamp_label,
            data_type: item.data_type,
            kind: item.kind.into(),
            summary: item.summary,
            media_md5: item.media_md5,
            thumb_md5: item.thumb_md5,
            data_id: item.data_id,
            file_size: item.file_size,
            media_ext: item.media_ext,
            children: item.children.into_iter().map(Self::from).collect(),
        }
    }
}

/// 内部标签（`type`）16 分支脱敏消息内容 DTO，彻底剥离 `ParsedContent::Image.aes_key`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewerMessageContentDto {
    Text {
        text: String,
    },
    Image {
        md5: Option<String>,
        local_file_stem: Option<String>,
        length: Option<u64>,
        thumb_length: Option<u64>,
    },
    Voice {
        length_ms: Option<u64>,
        voice_format: Option<i32>,
        client_msg_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript: Option<String>,
    },
    Video {
        md5: Option<String>,
        length: Option<u64>,
        play_length_sec: Option<u64>,
        thumb_length: Option<u64>,
    },
    File {
        file_name: String,
        size_bytes: Option<u64>,
        ext: Option<String>,
        md5: Option<String>,
    },
    Link {
        title: String,
        description: Option<String>,
        url: Option<String>,
        source_name: Option<String>,
        card: ViewerInfoCardDto,
    },
    Quote {
        text: String,
        quoted_sender: Option<String>,
        quoted_content: String,
        quoted_server_id: Option<i64>,
        quoted_type: Option<i32>,
    },
    MergedForward {
        title: String,
        items: Vec<ViewerForwardedItemDto>,
        truncated_by_depth: bool,
    },
    System {
        text: String,
    },
    Emoji {
        md5: Option<String>,
        product_id: Option<String>,
        local_cache_key: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        caption: Option<String>,
        card: ViewerInfoCardDto,
    },
    RedPacket {
        card: ViewerInfoCardDto,
    },
    Transfer {
        card: ViewerInfoCardDto,
    },
    Call {
        card: ViewerInfoCardDto,
    },
    Location {
        card: ViewerInfoCardDto,
    },
    MiniProgram {
        card: ViewerInfoCardDto,
    },
    Unknown {
        raw_type: i32,
        summary: String,
    },
}

/// 面向前端的脱敏单条富消息 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerMessageDto {
    pub local_id: i64,
    pub server_id: i64,
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub is_self: bool,
    pub timestamp: i64,
    pub text: String,
    pub shard: String,
    pub raw_type: i32,
    pub full_local_type: i64,
    pub compress_flag: i32,
    pub was_zstd_compressed: bool,
    pub content: ViewerMessageContentDto,
}

/// 脱敏会话时间线分页响应 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerMessagePageDto {
    pub messages: Vec<ViewerMessageDto>,
    pub next_cursor: Option<TimelineCursor>,
    pub has_more: bool,
}

/// 附件类别 DTO（与前端 `AttachmentMetaDto.category` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentMetaCategory {
    Image,
    Video,
    File,
    Other,
}

impl From<AttachmentCategory> for AttachmentMetaCategory {
    fn from(value: AttachmentCategory) -> Self {
        match value {
            AttachmentCategory::Image => Self::Image,
            AttachmentCategory::Video => Self::Video,
            AttachmentCategory::File => Self::File,
            AttachmentCategory::Other => Self::Other,
        }
    }
}

/// 附件元数据 DTO（绝不向前端暴露可任意读取的磁盘绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentMetaDto {
    pub md5: String,
    pub file_name: String,
    pub relative_path: String,
    pub file_size: Option<u64>,
    pub exists_locally: bool,
    pub category: AttachmentMetaCategory,
}

impl From<HardlinkAttachment> for AttachmentMetaDto {
    fn from(att: HardlinkAttachment) -> Self {
        Self {
            md5: att.md5,
            file_name: att.file_name,
            relative_path: att.relative_path,
            file_size: att.file_size,
            exists_locally: att.exists_locally,
            category: att.category.into(),
        }
    }
}

/// 图片/`Emoji` 请求种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerImageKind {
    Image,
    Emoji,
}

/// 图片请求清晰度变体：消息流默认 `"thumb"`，大图预览升级 `"original"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerImageVariant {
    Thumb,
    Original,
}

/// 图片/`Emoji` 懒解码入参。
#[derive(Debug, Clone, Deserialize)]
pub struct ResolveViewerImageInput {
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default)]
    pub local_file_stem: Option<String>,
    #[serde(default)]
    pub thumb_md5: Option<String>,
    #[serde(default)]
    pub record_data_id: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
    pub session_id: String,
    pub kind: ViewerImageKind,
    pub variant: ViewerImageVariant,
}

/// 将已缓存解码媒体安全另存为受控本地文件的入参。
#[derive(Debug, Clone, Deserialize)]
pub struct SaveCachedMediaInput {
    #[serde(default)]
    pub account_id: Option<String>,
    pub cache_key: String,
    #[serde(default)]
    pub destination_path: Option<String>,
    #[serde(default)]
    pub suggested_file_name: Option<String>,
}

/// 安全另存为缓存媒体文件的执行结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SaveCachedMediaResult {
    pub saved: bool,
    pub cancelled: bool,
    pub saved_path: Option<String>,
    pub byte_len: u64,
}

/// 语音按需转 `WAV` 入参。
#[derive(Debug, Clone, Deserialize)]
pub struct ResolveViewerVoiceInput {
    pub session_id: String,
    pub local_id: i64,
    pub server_id: i64,
    pub client_msg_id: Option<String>,
}

/// 媒体解析结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedMediaStatus {
    Decoded,
    FallbackThumbnail,
    NotFound,
}

/// 受控媒体按需解码结果 DTO（仅返回账号缓存键，不暴露磁盘绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedMediaDto {
    pub status: ResolvedMediaStatus,
    pub cache_key: Option<String>,
    pub mime_type: Option<String>,
    pub cache_hit: bool,
    pub fallback_reason: Option<String>,
}

/// 视频按需解析与令牌注册入参。
#[derive(Debug, Clone, Deserialize)]
pub struct ResolveViewerVideoInput {
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
}

/// 视频按需解析与流地址 DTO（仅返回 `chatfolio-media` 不透明令牌 URL 或回退缩略图 `cache_key`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedVideoDto {
    pub status: String,
    pub stream_url: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
    pub thumb_cache_key: Option<String>,
    pub thumb_mime_type: Option<String>,
    pub reason: Option<String>,
}

/// 本地文件附件探测与操作入参。
#[derive(Debug, Clone, Deserialize)]
pub struct ResolveViewerAttachmentInput {
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
}

/// 本地文件附件脱敏解析 DTO（含危险可执行扩展名拦截标志，绝不返回盘符绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedAttachmentDto {
    pub exists_locally: bool,
    pub file_name: String,
    pub relative_path: Option<String>,
    pub file_size: Option<u64>,
    pub extension: Option<String>,
    pub can_direct_open: bool,
    pub open_block_reason: Option<String>,
}

/// 本地附件桌面操作回执 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentActionResult {
    pub ok: bool,
    pub message: String,
}

/// 将只读源目录内的本地文件附件流式另存为外部受控路径入参。
#[derive(Debug, Clone, Deserialize)]
pub struct SaveViewerAttachmentInput {
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
    #[serde(default)]
    pub suggested_file_name: Option<String>,
    #[serde(default)]
    pub destination_path: Option<String>,
}

/// 将 `core-db` 的 [`RichMessageRecord`] 转换为剥离 `aes_key` 的 [`ViewerMessageDto`]（模块内复用别名）。
#[must_use]
pub(crate) fn map_record_to_viewer_dto(rich: RichMessageRecord) -> ViewerMessageDto {
    map_rich_message_to_dto(rich)
}

/// 将 `core-db` 的 [`RichMessageRecord`] 转换为剥离 `aes_key` 的 [`ViewerMessageDto`]。
#[must_use]
pub fn map_rich_message_to_dto(rich: RichMessageRecord) -> ViewerMessageDto {
    let raw_type = rich.raw_type;
    let fallback_text = rich.record.text.clone();
    let content = map_parsed_content_to_dto(rich.content, raw_type, &fallback_text);
    let text = match &content {
        ViewerMessageContentDto::Quote {
            text: clean_text,
            quoted_sender,
            quoted_content,
            ..
        } if contains_sensitive_xml_or_key_marker(&rich.record.text) => match quoted_sender {
            Some(sender) => format!("{clean_text} (引用 {sender}: {quoted_content})"),
            None => clean_text.clone(),
        },
        _ => rich.record.text,
    };

    ViewerMessageDto {
        local_id: rich.record.local_id,
        server_id: rich.record.server_id,
        session_id: rich.record.session_id,
        sender_id: rich.record.sender_id,
        sender_name: rich.record.sender_name,
        is_self: rich.record.is_self,
        timestamp: rich.record.timestamp,
        text,
        shard: rich.shard,
        raw_type: rich.raw_type,
        full_local_type: rich.full_local_type,
        compress_flag: rich.compress_flag,
        was_zstd_compressed: rich.was_zstd_compressed,
        content,
    }
}

fn contains_sensitive_xml_or_key_marker(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("<msg")
        || lower.contains("</msg>")
        || lower.contains("<?xml")
        || lower.contains("<appmsg")
        || lower.contains("aeskey")
        || lower.contains("cdnthumbaeskey")
        || lower.contains("aes_key")
}

fn sanitize_quote_field(raw: String, quoted_type: Option<i32>, is_quoted_body: bool) -> String {
    if !contains_sensitive_xml_or_key_marker(&raw) {
        return raw;
    }
    if is_quoted_body {
        match quoted_type {
            Some(3) => "[图片]".to_owned(),
            Some(34) => "[语音]".to_owned(),
            Some(43) => "[视频]".to_owned(),
            Some(47) => "[表情]".to_owned(),
            Some(48) => "[位置]".to_owned(),
            _ => "[引用消息]".to_owned(),
        }
    } else {
        "[引用消息]".to_owned()
    }
}

#[allow(clippy::too_many_lines)]
fn map_parsed_content_to_dto(
    content: ParsedContent,
    raw_type: i32,
    fallback_text: &str,
) -> ViewerMessageContentDto {
    match content {
        ParsedContent::Text { text } => ViewerMessageContentDto::Text { text },
        ParsedContent::Image {
            md5,
            aes_key: _,
            length,
            thumb_length,
            local_file_stem,
        } => ViewerMessageContentDto::Image {
            md5,
            local_file_stem,
            length,
            thumb_length,
        },
        ParsedContent::Voice {
            length_ms,
            voice_format,
            client_msg_id,
            transcript,
        } => ViewerMessageContentDto::Voice {
            length_ms,
            voice_format,
            client_msg_id,
            transcript: transcript
                .as_deref()
                .and_then(chatfolio_core_db::sanitize_voice_transcript),
        },
        ParsedContent::Video {
            md5,
            length,
            play_length_sec,
            thumb_length,
        } => ViewerMessageContentDto::Video {
            md5,
            length,
            play_length_sec,
            thumb_length,
        },
        ParsedContent::File {
            file_name,
            size_bytes,
            ext,
            md5,
        } => ViewerMessageContentDto::File {
            file_name,
            size_bytes,
            ext,
            md5,
        },
        ParsedContent::Link {
            title,
            description,
            url,
            source_name,
            card,
        } => ViewerMessageContentDto::Link {
            title,
            description,
            url,
            source_name,
            card: card.into(),
        },
        ParsedContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            quoted_server_id,
            quoted_type,
        } => ViewerMessageContentDto::Quote {
            text: sanitize_quote_field(text, quoted_type, false),
            quoted_sender,
            quoted_content: sanitize_quote_field(quoted_content, quoted_type, true),
            quoted_server_id,
            quoted_type,
        },
        ParsedContent::MergedForward {
            title,
            items,
            truncated_by_depth,
        } => ViewerMessageContentDto::MergedForward {
            title,
            items: items.into_iter().map(ViewerForwardedItemDto::from).collect(),
            truncated_by_depth,
        },
        ParsedContent::System { text } => ViewerMessageContentDto::System { text },
        ParsedContent::Emoji {
            md5,
            product_id,
            local_cache_key,
            width,
            height,
            card,
        } => ViewerMessageContentDto::Emoji {
            md5,
            product_id,
            local_cache_key,
            width,
            height,
            caption: None,
            card: card.into(),
        },
        ParsedContent::Card(card) => map_info_card_to_dto(card, raw_type, fallback_text),
        ParsedContent::Unknown {
            raw_type: content_raw,
            summary,
        } => ViewerMessageContentDto::Unknown {
            raw_type: content_raw,
            summary,
        },
    }
}

fn map_info_card_to_dto(
    card: InfoCard,
    raw_type: i32,
    fallback_text: &str,
) -> ViewerMessageContentDto {
    let category = card.category;
    let dto: ViewerInfoCardDto = card.into();
    match category {
        CardCategory::RedPacket => ViewerMessageContentDto::RedPacket { card: dto },
        CardCategory::Transfer => ViewerMessageContentDto::Transfer { card: dto },
        CardCategory::Call => ViewerMessageContentDto::Call { card: dto },
        CardCategory::Location => ViewerMessageContentDto::Location { card: dto },
        CardCategory::MiniProgram => ViewerMessageContentDto::MiniProgram { card: dto },
        CardCategory::Link => ViewerMessageContentDto::Link {
            title: dto.title.clone(),
            description: dto.subtitle.clone(),
            url: None,
            source_name: None,
            card: dto,
        },
        CardCategory::File => ViewerMessageContentDto::File {
            file_name: dto.title,
            size_bytes: None,
            ext: None,
            md5: None,
        },
        CardCategory::Emoji => ViewerMessageContentDto::Emoji {
            md5: None,
            product_id: None,
            local_cache_key: None,
            width: None,
            height: None,
            caption: None,
            card: dto,
        },
        CardCategory::Unknown => {
            let summary = if !dto.title.trim().is_empty() {
                dto.title
            } else if let Some(sub) = dto.subtitle.filter(|s| !s.trim().is_empty()) {
                sub
            } else {
                fallback_text.to_owned()
            };
            ViewerMessageContentDto::Unknown { raw_type, summary }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. 全部 9 个浏览与受控媒体核心服务实现
// ---------------------------------------------------------------------------

/// 获取当前激活账号的只读浏览上下文摘要。
pub fn get_viewer_account_context(
    state: &ViewerState,
) -> Result<ViewerAccountContextDto, AppError> {
    let paths = resolve_paths_or_err()?;
    let (_read_guard, handle) = acquire_session_with_paths(&paths, state, None, true)?;
    Ok(build_account_context_dto(&handle))
}

/// 使用指定 [`ConfigPaths`] 获取当前激活账号只读浏览上下文摘要。
pub fn get_viewer_account_context_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
) -> Result<ViewerAccountContextDto, AppError> {
    let (_read_guard, handle) = acquire_session_with_paths(paths, state, None, false)?;
    Ok(build_account_context_dto(&handle))
}

fn build_account_context_dto(handle: &SessionHandle) -> ViewerAccountContextDto {
    let profile = handle.db.profile();
    let inv = handle.db.inventory();
    ViewerAccountContextDto {
        account_id: handle.account_id.clone(),
        wxid: profile.wxid,
        display_name: profile.display_name,
        message_shard_count: inv.message_shards.len(),
        has_session_db: inv.session_db.is_some(),
        has_contact_db: inv.contact_db.is_some(),
        has_head_image_db: inv.head_image_db.is_some(),
        has_hardlink_db: inv.hardlink_db.is_some(),
        has_emoticon_db: inv.emoticon_db.is_some(),
        has_media_shards: !inv.media_shards.is_empty(),
        has_v2_media_key: handle.verified_v2_key.is_some()
            || handle.has_vault_v2_key
            || handle.has_kvcomm_files,
        has_emoticon_key: handle.verified_emoticon_key.is_some()
            || handle.has_vault_emoticon_key
            || handle.has_kvcomm_files,
        has_ffmpeg_configured: handle.ffmpeg_source != FfmpegSource::None,
        ffmpeg_source: handle.ffmpeg_source,
    }
}

/// 利用账号只读 `emoticon.db` 为表情消息补充脱敏标题、宽高与包分组标识（按 `md5` 去重查询，失败静默降级）。
pub(crate) fn enrich_viewer_messages_with_emoticon_db(
    db: &AccountDb,
    messages: &mut [ViewerMessageDto],
) {
    if db.inventory().emoticon_db.is_none() {
        return;
    }
    let mut cache: HashMap<String, Option<EmoticonRecord>> = HashMap::new();
    for msg in messages {
        if let ViewerMessageContentDto::Emoji {
            md5: Some(md5_hex),
            product_id,
            width,
            height,
            caption,
            ..
        } = &mut msg.content
        {
            let record_opt = cache
                .entry(md5_hex.clone())
                .or_insert_with(|| db.lookup_emoticon_by_md5(md5_hex).ok().flatten());
            if let Some(rec) = record_opt.as_ref() {
                if caption.is_none() {
                    caption.clone_from(&rec.caption);
                }
                if width.is_none() {
                    *width = rec.width;
                }
                if height.is_none() {
                    *height = rec.height;
                }
                if product_id.is_none() {
                    product_id.clone_from(&rec.product_id);
                }
            }
        }
    }
}

/// 列出当前激活账号的聊天会话列表（按最新时间倒序，支持本地不区分大小写关键字过滤）。
pub fn list_viewer_sessions(
    state: &ViewerState,
    query: Option<&str>,
) -> Result<Vec<ViewerSessionDto>, AppError> {
    let paths = resolve_paths_or_err()?;
    let (_read_guard, handle) = acquire_session_with_paths(&paths, state, None, true)?;
    list_viewer_sessions_in_handle(&handle, query)
}

/// 使用指定 [`ConfigPaths`] 列出当前激活账号的会话列表。
pub fn list_viewer_sessions_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    query: Option<&str>,
) -> Result<Vec<ViewerSessionDto>, AppError> {
    let (_read_guard, handle) = acquire_session_with_paths(paths, state, None, false)?;
    list_viewer_sessions_in_handle(&handle, query)
}

fn list_viewer_sessions_in_handle(
    handle: &SessionHandle,
    query: Option<&str>,
) -> Result<Vec<ViewerSessionDto>, AppError> {
    let needle = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let has_head_db = handle.db.inventory().head_image_db.is_some();

    let sessions = handle.db.list_sessions()?;
    let mut out = Vec::with_capacity(sessions.len());
    for session in sessions {
        if let Some(ref keyword) = needle {
            let title_match = session.title.to_lowercase().contains(keyword);
            let id_match = session.session_id.to_lowercase().contains(keyword);
            let preview_match = session
                .last_message_preview
                .as_deref()
                .is_some_and(|p| p.to_lowercase().contains(keyword));
            if !title_match && !id_match && !preview_match {
                continue;
            }
        }
        let has_avatar = has_head_db
            && handle
                .db
                .read_head_image(&session.session_id)
                .ok()
                .flatten()
                .is_some();

        out.push(ViewerSessionDto {
            session_id: session.session_id,
            title: session.title,
            is_group: session.is_group,
            last_timestamp: session.last_timestamp,
            last_message_preview: session.last_message_preview,
            has_avatar,
            is_folded: session.is_folded,
            session_kind: session.session_kind,
            unread_count: session.unread_count,
        });
    }

    Ok(out)
}

/// 按 `(timestamp, local_id, shard)` 稳定倒序游标分页查询指定会话的脱敏消息记录。
pub fn get_session_messages(
    state: &ViewerState,
    input: &GetSessionMessagesInput,
) -> Result<ViewerMessagePageDto, AppError> {
    let paths = resolve_paths_or_err()?;
    get_session_messages_inner(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 倒序分页查询指定会话的脱敏消息记录。
pub fn get_session_messages_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &GetSessionMessagesInput,
) -> Result<ViewerMessagePageDto, AppError> {
    get_session_messages_inner(paths, state, input, false)
}

fn get_session_messages_inner(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &GetSessionMessagesInput,
    allow_system_kvcomm: bool,
) -> Result<ViewerMessagePageDto, AppError> {
    let session_id = validate_non_empty_identifier(&input.session_id, "session_id")?;
    let limit = input
        .limit
        .clamp(MIN_MESSAGE_PAGE_LIMIT, MAX_MESSAGE_PAGE_LIMIT);

    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    get_session_messages_in_handle(&handle, session_id, input.before.clone(), limit)
}

fn get_session_messages_in_handle(
    handle: &SessionHandle,
    session_id: &str,
    before: Option<TimelineCursor>,
    limit: usize,
) -> Result<ViewerMessagePageDto, AppError> {
    let is_first_page = before.is_none();
    let page = handle
        .db
        .read_session_messages_desc(session_id, before, limit)?;

    if page.messages.is_empty() && is_first_page {
        let known_in_contacts = handle.db.resolve_contact(session_id).is_some();
        let known_in_sessions = handle
            .db
            .list_sessions()
            .is_ok_and(|list| list.iter().any(|s| s.session_id == session_id));
        if !known_in_contacts && !known_in_sessions {
            return Err(AppError::session_not_found());
        }
    }

    let mut messages: Vec<ViewerMessageDto> = page
        .messages
        .into_iter()
        .map(map_rich_message_to_dto)
        .collect();
    enrich_viewer_messages_with_emoticon_db(&handle.db, &mut messages);

    Ok(ViewerMessagePageDto {
        messages,
        next_cursor: page.next_cursor,
        has_more: page.has_more,
    })
}

/// 从已复用 `AccountDb` 查询联系人备注/昵称/头像元数据。
pub fn get_viewer_contact(
    state: &ViewerState,
    username: &str,
) -> Result<Option<ContactInfo>, AppError> {
    let paths = resolve_paths_or_err()?;
    let target = validate_non_empty_identifier(username, "username")?;
    let (_read_guard, handle) = acquire_session_with_paths(&paths, state, None, true)?;
    Ok(handle.db.resolve_contact(target).cloned())
}

/// 使用指定 [`ConfigPaths`] 查询联系人元数据。
pub fn get_viewer_contact_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    username: &str,
) -> Result<Option<ContactInfo>, AppError> {
    let target = validate_non_empty_identifier(username, "username")?;
    let (_read_guard, handle) = acquire_session_with_paths(paths, state, None, false)?;
    Ok(handle.db.resolve_contact(target).cloned())
}

/// 经 `hardlink.db` SQL 条件下推返回脱敏附件元数据（绝不暴露磁盘绝对路径）。
pub fn get_attachment_metadata(
    state: &ViewerState,
    md5: &str,
) -> Result<Option<AttachmentMetaDto>, AppError> {
    let paths = resolve_paths_or_err()?;
    let clean_md5 = validate_safe_md5(md5)?;
    let (_read_guard, handle) = acquire_session_with_paths(&paths, state, None, true)?;
    let attachment = handle.db.resolve_hardlink_by_md5(&clean_md5)?;
    Ok(attachment.map(AttachmentMetaDto::from))
}

/// 使用指定 [`ConfigPaths`] 查询脱敏附件元数据。
pub fn get_attachment_metadata_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    md5: &str,
) -> Result<Option<AttachmentMetaDto>, AppError> {
    let clean_md5 = validate_safe_md5(md5)?;
    let (_read_guard, handle) = acquire_session_with_paths(paths, state, None, false)?;
    let attachment = handle.db.resolve_hardlink_by_md5(&clean_md5)?;
    Ok(attachment.map(AttachmentMetaDto::from))
}

/// 从 `head_image.db` 直接读取联系人本地头像原始字节（缺失返回 `MEDIA_NOT_FOUND`）。
pub fn get_contact_avatar_bytes(
    state: &ViewerState,
    username: &str,
) -> Result<Vec<u8>, AppError> {
    let paths = resolve_paths_or_err()?;
    get_contact_avatar_bytes_inner(&paths, state, username, true)
}

/// 使用指定 [`ConfigPaths`] 读取联系人本地头像原始字节。
pub fn get_contact_avatar_bytes_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    username: &str,
) -> Result<Vec<u8>, AppError> {
    get_contact_avatar_bytes_inner(paths, state, username, false)
}

fn get_contact_avatar_bytes_inner(
    paths: &ConfigPaths,
    state: &ViewerState,
    username: &str,
    allow_system_kvcomm: bool,
) -> Result<Vec<u8>, AppError> {
    let target = validate_non_empty_identifier(username, "username")?;
    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    let Some(entry) = handle.db.read_head_image(target)? else {
        return Err(AppError::media_not_found(
            "本地头像库中未找到该联系人的头像缓存。",
            "ChatFolio 坚持纯离线只读原则，绝不联网拉取头像。",
        ));
    };
    if entry.bytes.is_empty() {
        return Err(AppError::media_not_found(
            "本地头像缓存数据为空。",
            "ChatFolio 坚持纯离线只读原则，绝不联网拉取头像。",
        ));
    }
    Ok(entry.bytes)
}

/// 从指定账号工作区 `db/` 目录轻量只读读取账号本人本地头像原始字节（支持多账号引导页读取任意已解密账号）。
pub fn get_account_self_avatar_bytes(
    state: &ViewerState,
    account_id: &str,
) -> Result<Vec<u8>, AppError> {
    let paths = resolve_paths_or_err()?;
    get_account_self_avatar_bytes_with_paths(&paths, state, account_id)
}

/// 使用指定 [`ConfigPaths`] 轻量只读读取任意已解密账号本人的本地头像原始字节。
pub fn get_account_self_avatar_bytes_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    account_id: &str,
) -> Result<Vec<u8>, AppError> {
    let clean_account_id = validate_non_empty_identifier(account_id, "account_id")?;
    validate_account_id(clean_account_id)?;
    let _read_guard = state.acquire_read_guard(clean_account_id)?;

    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::new(
            "CONFIG_ERROR",
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确。",
        )
    })?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let db_dir = workspace_dir
        .join("accounts")
        .join(clean_account_id)
        .join("db");
    if !db_dir.is_dir() || !dir_contains_sqlite_db(&db_dir) {
        return Err(AppError::media_not_found(
            "该账号尚未完成解密，暂无法读取本地头像。",
            "请先完成密钥获取与首次解密。",
        ));
    }
    state.recover_wal_patches(&db_dir)?;

    let wxid = if let Ok((meta, media_keys)) =
        read_vault_metadata_and_media_keys(&workspace_dir, clean_account_id)
    {
        drop(media_keys);
        let trimmed = meta.wxid.trim();
        if trimmed.is_empty() {
            extract_wxid_from_account_id(clean_account_id)
        } else {
            trimmed.to_owned()
        }
    } else {
        let (plain_wxid, _, _) =
            crate::setup::resolve_fallback_plaintext_identity(&workspace_dir, clean_account_id);
        plain_wxid.unwrap_or_else(|| extract_wxid_from_account_id(clean_account_id))
    };

    let Some(entry) = read_account_self_avatar(&db_dir, &wxid)? else {
        return Err(AppError::media_not_found(
            "本地头像库中未找到该账号本人的头像缓存。",
            "ChatFolio 坚持纯离线只读原则，绝不联网拉取头像。",
        ));
    };
    if entry.bytes.is_empty() {
        return Err(AppError::media_not_found(
            "本地头像缓存数据为空。",
            "ChatFolio 坚持纯离线只读原则，绝不联网拉取头像。",
        ));
    }
    Ok(entry.bytes)
}

struct ValidatedImageRequest<'a> {
    session_id: &'a str,
    md5: Option<String>,
    local_file_stem: Option<String>,
    thumb_md5: Option<String>,
    record_data_id: Option<String>,
    timestamp: Option<i64>,
    kind: ViewerImageKind,
    variant: ViewerImageVariant,
}

/// 按需懒解码图片或本地 `Emoji`（支持 `variant = "thumb" | "original"`、V2 双源样本验真与 `WxAM` 诚实降级）。
pub fn resolve_viewer_image(
    state: &ViewerState,
    input: &ResolveViewerImageInput,
) -> Result<ResolvedMediaDto, AppError> {
    let paths = resolve_paths_or_err()?;
    resolve_viewer_image_inner(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 按需懒解码图片或本地 `Emoji`。
pub fn resolve_viewer_image_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerImageInput,
) -> Result<ResolvedMediaDto, AppError> {
    resolve_viewer_image_inner(paths, state, input, false)
}

fn resolve_viewer_image_inner(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerImageInput,
    allow_system_kvcomm: bool,
) -> Result<ResolvedMediaDto, AppError> {
    let md5 = validate_optional_hex_identifier(input.md5.as_deref(), "MD5")?;
    let local_file_stem =
        validate_optional_hex_identifier(input.local_file_stem.as_deref(), "local_file_stem")?;
    let thumb_md5 = validate_optional_hex_identifier(input.thumb_md5.as_deref(), "thumb_md5")?;
    let record_data_id = validate_optional_record_data_id(input.record_data_id.as_deref())?;
    if md5.is_none()
        && local_file_stem.is_none()
        && thumb_md5.is_none()
        && record_data_id.is_none()
    {
        return Err(AppError::invalid_argument(
            "媒体 MD5、local_file_stem、thumb_md5 与 record_data_id 不能同时为空。",
            "请至少提供合法的十六进制 MD5、local_file_stem 或子媒体 record_data_id 标识。",
        ));
    }
    let session_id = validate_non_empty_identifier(&input.session_id, "session_id")?;

    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    let _decode_permit = state.acquire_decode_permit();

    let req = ValidatedImageRequest {
        session_id,
        md5,
        local_file_stem,
        thumb_md5,
        record_data_id,
        timestamp: input.timestamp,
        kind: input.kind,
        variant: input.variant,
    };
    resolve_viewer_image_in_handle(state, &handle, &req)
}

fn resolve_viewer_image_in_handle(
    state: &ViewerState,
    handle: &SessionHandle,
    req: &ValidatedImageRequest<'_>,
) -> Result<ResolvedMediaDto, AppError> {
    let (original_candidate, thumb_candidate) = locate_image_candidates(
        handle,
        req.session_id,
        req.md5.as_deref(),
        req.local_file_stem.as_deref(),
        req.thumb_md5.as_deref(),
        req.record_data_id.as_deref(),
        req.timestamp,
        req.kind,
    )?;

    match req.variant {
        ViewerImageVariant::Thumb => {
            if let Some(thumb_path) = thumb_candidate {
                return decode_image_file_into_dto(
                    state,
                    handle,
                    req.kind,
                    &thumb_path,
                    None,
                );
            }
            if let Some(orig_path) = original_candidate {
                return decode_image_file_into_dto(
                    state,
                    handle,
                    req.kind,
                    &orig_path,
                    None,
                );
            }
            Ok(not_found_image_dto(req.kind))
        }
        ViewerImageVariant::Original => {
            if let Some(orig_path) = original_candidate {
                return decode_image_file_into_dto(
                    state,
                    handle,
                    req.kind,
                    &orig_path,
                    thumb_candidate.as_deref(),
                );
            }
            if let Some(thumb_path) = thumb_candidate {
                return Ok(decode_fallback_thumbnail_file(
                    state,
                    handle,
                    req.kind,
                    &thumb_path,
                    "本地原图文件缺失或已被微信清理，已诚实回退展示本地缩略图。".to_owned(),
                ));
            }
            Ok(not_found_image_dto(req.kind))
        }
    }
}

fn not_found_image_dto(kind: ViewerImageKind) -> ResolvedMediaDto {
    let reason = match kind {
        ViewerImageKind::Emoji => {
            "本地未找到该表情的离线缓存文件（纯离线只读，不请求远端表情 CDN）。"
        }
        ViewerImageKind::Image => {
            "本地未找到该图片的原图与缩略图文件（可能已被微信清理，绝不联网下载）。"
        }
    };
    ResolvedMediaDto {
        status: ResolvedMediaStatus::NotFound,
        cache_key: None,
        mime_type: None,
        cache_hit: false,
        fallback_reason: Some(reason.to_owned()),
    }
}

#[allow(clippy::too_many_arguments)]
fn locate_image_candidates(
    handle: &SessionHandle,
    session_id: &str,
    md5: Option<&str>,
    local_file_stem: Option<&str>,
    thumb_md5: Option<&str>,
    record_data_id: Option<&str>,
    timestamp: Option<i64>,
    kind: ViewerImageKind,
) -> Result<(Option<PathBuf>, Option<PathBuf>), AppError> {
    let mut thumb_path: Option<PathBuf> = None;
    let mut original_path: Option<PathBuf> = None;

    for probe_md5 in [md5, thumb_md5].into_iter().flatten() {
        if original_path.is_some() && thumb_path.is_some() {
            break;
        }
        let hardlinks = handle.db.resolve_hardlinks_by_md5(probe_md5)?;
        if thumb_path.is_none() {
            thumb_path = handle.db.probe_local_thumbnail_by_md5(probe_md5)?;
        }

        for att in &hardlinks {
            if !att.exists_locally {
                continue;
            }
            let Some(path) = att.resolved_path.as_ref() else {
                continue;
            };
            if is_thumbnail_filename(&att.file_name) || thumb_md5 == Some(probe_md5) {
                if thumb_path.is_none() {
                    thumb_path = Some(path.clone());
                }
            } else if original_path.is_none()
                || matches!(att.category, AttachmentCategory::Image)
            {
                original_path = Some(path.clone());
            }
        }
    }

    if kind == ViewerImageKind::Image && (original_path.is_none() || thumb_path.is_none()) {
        let mut stems: Vec<&str> = Vec::with_capacity(3);
        if let Some(stem) = local_file_stem {
            stems.push(stem);
        }
        if let Some(md5_hex) = md5
            && !stems.contains(&md5_hex)
        {
            stems.push(md5_hex);
        }
        if let Some(tmd5) = thumb_md5
            && !stems.contains(&tmd5)
        {
            stems.push(tmd5);
        }
        for stem in stems {
            if original_path.is_some() && thumb_path.is_some() {
                break;
            }
            let (probed_orig, probed_thumb) = handle
                .db
                .probe_image_candidates_by_packed_stem(session_id, timestamp, stem)?;
            if original_path.is_none() {
                original_path = probed_orig;
            }
            if thumb_path.is_none() {
                thumb_path = probed_thumb;
            }
        }
    }

    if record_data_id.is_some() && (original_path.is_none() || thumb_path.is_none()) {
        let (rec_orig, rec_thumb) = handle.db.probe_record_media_candidates(
            session_id,
            record_data_id,
            md5,
            thumb_md5,
            timestamp,
        )?;
        if original_path.is_none() {
            original_path = rec_orig;
        }
        if thumb_path.is_none() {
            thumb_path = rec_thumb;
        }
    }

    if kind == ViewerImageKind::Emoji
        && (original_path.is_none() || thumb_path.is_none())
        && let Some(source_root) = handle.source_account_dir.as_deref()
    {
        probe_emoji_candidates_for_keys(
            source_root,
            md5,
            local_file_stem,
            thumb_md5,
            timestamp,
            &mut original_path,
            &mut thumb_path,
        );
    }

    Ok((original_path, thumb_path))
}

fn probe_emoji_candidates_for_keys(
    source_root: &Path,
    md5: Option<&str>,
    local_file_stem: Option<&str>,
    thumb_md5: Option<&str>,
    timestamp: Option<i64>,
    original_path: &mut Option<PathBuf>,
    thumb_path: &mut Option<PathBuf>,
) {
    let mut keys: Vec<&str> = Vec::with_capacity(3);
    if let Some(md5_hex) = md5 {
        keys.push(md5_hex);
    }
    if let Some(stem) = local_file_stem
        && !keys.contains(&stem)
    {
        keys.push(stem);
    }
    if let Some(tmd5) = thumb_md5
        && !keys.contains(&tmd5)
    {
        keys.push(tmd5);
    }
    for emoji_key in keys {
        if original_path.is_some() && thumb_path.is_some() {
            break;
        }
        let (probed_orig, probed_thumb) =
            probe_local_emoji_candidates(source_root, emoji_key, timestamp);
        if original_path.is_none() {
            *original_path = probed_orig;
        }
        if thumb_path.is_none() {
            *thumb_path = probed_thumb;
        }
    }
}

fn decode_media_bytes_with_keys(
    state: &ViewerState,
    handle: &SessionHandle,
    kind: ViewerImageKind,
    raw: &[u8],
    wxam_options: &WxamDecodeOptions,
) -> Result<(DecodeOutcome, bool), AppError> {
    let raw_hash = AccountMediaCache::sha256_hex(raw);
    let cache_hit =
        is_image_already_cached(&handle.media_cache, kind, raw, &raw_hash, wxam_options);

    let v2_key = if raw.starts_with(V2_HEADER_PREFIX) && !cache_hit {
        Some(resolve_or_verify_session_v2_key(state, handle, raw)?)
    } else {
        handle.verified_v2_key.clone()
    };

    let mut emoticon_key_err: Option<AppError> = None;
    let emoticon_key = if kind == ViewerImageKind::Emoji
        && !cache_hit
        && !raw.starts_with(V2_HEADER_PREFIX)
        && detect_plaintext_image_format(raw).is_none()
        && !raw.is_empty()
        && raw.len().is_multiple_of(16)
    {
        match resolve_or_verify_session_emoticon_key(state, handle, raw) {
            Ok(spec) => Some(spec),
            Err(err) => {
                emoticon_key_err = Some(err);
                None
            }
        }
    } else {
        handle.verified_emoticon_key.clone()
    };

    let outcome = match kind {
        ViewerImageKind::Emoji => {
            match handle.media_cache.decode_emoji_bytes_cached(
                raw,
                v2_key.as_ref(),
                emoticon_key.as_ref(),
                wxam_options,
            ) {
                Ok(outcome) => outcome,
                Err(err) => {
                    return Err(emoticon_key_err.unwrap_or_else(|| err.into()));
                }
            }
        }
        ViewerImageKind::Image => handle.media_cache.decode_image_bytes_cached(
            raw,
            v2_key.as_ref(),
            wxam_options,
        )?,
    };

    Ok((outcome, cache_hit))
}

fn decode_image_file_into_dto(
    state: &ViewerState,
    handle: &SessionHandle,
    kind: ViewerImageKind,
    target_path: &Path,
    fallback_thumb: Option<&Path>,
) -> Result<ResolvedMediaDto, AppError> {
    if !target_path.is_file() {
        let reason = format!(
            "本地图片文件不存在或已被微信清理：{}",
            target_path
                .file_name()
                .map_or_else(|| "unknown".to_owned(), |n| n.to_string_lossy().into_owned())
        );
        return match fallback_thumb {
            Some(thumb) => Ok(decode_fallback_thumbnail_file(
                state, handle, kind, thumb, reason,
            )),
            None => Ok(ResolvedMediaDto {
                status: ResolvedMediaStatus::FallbackThumbnail,
                cache_key: None,
                mime_type: None,
                cache_hit: false,
                fallback_reason: Some(reason),
            }),
        };
    }

    let raw = fs::read(target_path).map_err(|err| {
        AppError::media_error(
            format!("只读读取本地图片文件失败: {err}"),
            "请检查微信源目录文件读取权限。",
        )
    })?;

    let wxam_options =
        build_viewer_wxam_options(handle, kind, fallback_thumb.map(Path::to_path_buf));

    let (outcome, cache_hit) =
        decode_media_bytes_with_keys(state, handle, kind, &raw, &wxam_options)?;

    match outcome {
        DecodeOutcome::Decoded { output_path, .. } => {
            let (cache_key, mime_type) = extract_cache_key_and_mime(&output_path)?;
            Ok(ResolvedMediaDto {
                status: ResolvedMediaStatus::Decoded,
                cache_key: Some(cache_key),
                mime_type: Some(mime_type.to_owned()),
                cache_hit,
                fallback_reason: None,
            })
        }
        DecodeOutcome::FallbackThumbnail {
            thumbnail_path,
            reason,
        } => {
            if let Some(thumb_str) = thumbnail_path {
                Ok(decode_fallback_thumbnail_file(
                    state,
                    handle,
                    kind,
                    Path::new(&thumb_str),
                    reason,
                ))
            } else {
                Ok(ResolvedMediaDto {
                    status: ResolvedMediaStatus::FallbackThumbnail,
                    cache_key: None,
                    mime_type: None,
                    cache_hit: false,
                    fallback_reason: Some(reason),
                })
            }
        }
    }
}

fn build_viewer_wxam_options(
    handle: &SessionHandle,
    kind: ViewerImageKind,
    thumbnail_path: Option<PathBuf>,
) -> WxamDecodeOptions {
    match kind {
        ViewerImageKind::Emoji => {
            WxamDecodeOptions::for_emoji(handle.ffmpeg_path.clone(), thumbnail_path)
        }
        ViewerImageKind::Image => WxamDecodeOptions {
            ffmpeg_path: handle.ffmpeg_path.clone(),
            thumbnail_path,
            output_format: WxamOutputFormat::Jpeg,
            animated_output_format: Some(WxamOutputFormat::Gif),
            max_frames: Some(300),
        },
    }
}

/// 以 `thumbnail_path = None`（严格防递归）解码本地降级缩略图，同时保留 `fallback_thumbnail` 状态与原因。
fn decode_fallback_thumbnail_file(
    state: &ViewerState,
    handle: &SessionHandle,
    kind: ViewerImageKind,
    thumb_path: &Path,
    reason: String,
) -> ResolvedMediaDto {
    let fallback_none = |r: String| ResolvedMediaDto {
        status: ResolvedMediaStatus::FallbackThumbnail,
        cache_key: None,
        mime_type: None,
        cache_hit: false,
        fallback_reason: Some(r),
    };

    if !thumb_path.is_file() {
        return fallback_none(reason);
    }

    let Ok(raw) = fs::read(thumb_path) else {
        return fallback_none(reason);
    };

    let no_recurse_opts = build_viewer_wxam_options(handle, kind, None);

    match decode_media_bytes_with_keys(state, handle, kind, &raw, &no_recurse_opts) {
        Ok((DecodeOutcome::Decoded { output_path, .. }, cache_hit)) => {
            if let Ok((cache_key, mime_type)) = extract_cache_key_and_mime(&output_path) {
                ResolvedMediaDto {
                    status: ResolvedMediaStatus::FallbackThumbnail,
                    cache_key: Some(cache_key),
                    mime_type: Some(mime_type.to_owned()),
                    cache_hit,
                    fallback_reason: Some(reason),
                }
            } else {
                fallback_none(reason)
            }
        }
        Ok((DecodeOutcome::FallbackThumbnail { .. }, _)) | Err(_) => fallback_none(reason),
    }
}

fn is_image_already_cached(
    cache: &AccountMediaCache,
    kind: ViewerImageKind,
    raw: &[u8],
    raw_hash: &str,
    wxam_options: &WxamDecodeOptions,
) -> bool {
    if raw.starts_with(WXAM_HEADER_PREFIX) {
        let effective_fmt = effective_wxam_output_format(raw, wxam_options);
        if cache
            .lookup_cached(raw_hash, effective_fmt.extension())
            .is_some()
        {
            return true;
        }
        return effective_fmt == WxamOutputFormat::Webp
            && cache.lookup_cached(raw_hash, "gif").is_some();
    }
    if kind == ViewerImageKind::Emoji
        && let Some(fmt) = detect_plaintext_image_format(raw)
    {
        return cache.lookup_cached(raw_hash, fmt.extension()).is_some();
    }
    IMAGE_CACHE_EXTENSIONS
        .iter()
        .any(|ext| cache.lookup_cached(raw_hash, ext).is_some())
}

fn resolve_or_verify_session_emoticon_key(
    state: &ViewerState,
    handle: &SessionHandle,
    sample_cipher: &[u8],
) -> Result<EmoticonKeySpec, AppError> {
    if let Some(existing) = handle.verified_emoticon_key.as_ref()
        && existing.is_sample_verified()
    {
        return Ok(existing.clone());
    }
    if let Some(cached) =
        state.cached_verified_emoticon_key(&handle.account_id, &handle.workspace_dir)
    {
        return Ok(cached);
    }

    let kvcomm_dir = find_candidate_kvcomm_dir_with_roots(
        handle.source_account_dir.as_deref(),
        &handle.system_kvcomm_roots,
    );
    let mut offline_key_set: Option<KeySet> = None;
    if let Ok((_, media_keys)) =
        read_vault_metadata_and_media_keys(&handle.workspace_dir, &handle.account_id)
        && let Some(offline_emoticon) = media_keys.emoticon_key
    {
        let mut ks = KeySet::new();
        ks.emoticon_key = Some(offline_emoticon);
        offline_key_set = Some(ks);
    }

    let (verified, _source) = resolve_and_verify_emoticon_key_with_fallback(
        kvcomm_dir.as_deref(),
        Some(&handle.wxid),
        offline_key_set.as_ref(),
        sample_cipher,
    )?;

    state.cache_verified_emoticon_key(&handle.account_id, &handle.workspace_dir, verified.clone());
    Ok(verified)
}

fn resolve_or_verify_session_v2_key(
    state: &ViewerState,
    handle: &SessionHandle,
    sample_v2_dat: &[u8],
) -> Result<V2ImageKeySpec, AppError> {
    if let Some(existing) = handle.verified_v2_key.as_ref()
        && existing.is_sample_verified()
    {
        return Ok(existing.clone());
    }

    let kvcomm_dir = find_candidate_kvcomm_dir_with_roots(
        handle.source_account_dir.as_deref(),
        &handle.system_kvcomm_roots,
    );
    let mut offline_key_set: Option<KeySet> = None;
    if let Ok((_, media_keys)) =
        read_vault_metadata_and_media_keys(&handle.workspace_dir, &handle.account_id)
        && let Some(offline_v2) = media_keys.v2_media_key
    {
        let mut ks = KeySet::new();
        ks.v2_media_key = Some(offline_v2);
        offline_key_set = Some(ks);
    }

    let verified = resolve_and_verify_v2_key(
        kvcomm_dir.as_deref(),
        Some(&handle.wxid),
        offline_key_set.as_ref(),
        sample_v2_dat,
    )?;

    state.cache_verified_v2_key(&handle.account_id, &handle.workspace_dir, verified.clone());
    Ok(verified)
}

/// 按需懒转码语音消息（优先 `media_*.db` SQL 条件下推，缺失回退本地语音文件，进程内直转 `24kHz WAV` 去重缓存）。
pub fn resolve_viewer_voice(
    state: &ViewerState,
    input: &ResolveViewerVoiceInput,
) -> Result<ResolvedMediaDto, AppError> {
    let paths = resolve_paths_or_err()?;
    resolve_viewer_voice_inner(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 按需转码语音消息至 `WAV` 缓存。
pub fn resolve_viewer_voice_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerVoiceInput,
) -> Result<ResolvedMediaDto, AppError> {
    resolve_viewer_voice_inner(paths, state, input, false)
}

fn resolve_viewer_voice_inner(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerVoiceInput,
    allow_system_kvcomm: bool,
) -> Result<ResolvedMediaDto, AppError> {
    let session_id = validate_non_empty_identifier(&input.session_id, "session_id")?;

    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    let _decode_permit = state.acquire_decode_permit();

    let local_opt = (input.local_id > 0).then_some(input.local_id);
    let server_opt = (input.server_id > 0).then_some(input.server_id);

    let silk_bytes = find_voice_silk_bytes(
        &handle,
        session_id,
        local_opt,
        server_opt,
        input.client_msg_id.as_deref(),
    )?;

    let Some(bytes) = silk_bytes else {
        return Ok(ResolvedMediaDto {
            status: ResolvedMediaStatus::NotFound,
            cache_key: None,
            mime_type: None,
            cache_hit: false,
            fallback_reason: Some(
                "本地 media_*.db 与语音目录中均未找到该语音消息的 SILK 数据。".to_owned(),
            ),
        });
    };

    let hash = AccountMediaCache::sha256_hex(&bytes);
    let cache_hit = handle.media_cache.lookup_cached(&hash, "wav").is_some();
    let outcome = handle.media_cache.decode_silk_bytes_cached(&bytes)?;

    match outcome {
        DecodeOutcome::Decoded { output_path, .. } => {
            let (cache_key, mime_type) = extract_cache_key_and_mime(&output_path)?;
            Ok(ResolvedMediaDto {
                status: ResolvedMediaStatus::Decoded,
                cache_key: Some(cache_key),
                mime_type: Some(mime_type.to_owned()),
                cache_hit,
                fallback_reason: None,
            })
        }
        DecodeOutcome::FallbackThumbnail { reason, .. } => Ok(ResolvedMediaDto {
            status: ResolvedMediaStatus::NotFound,
            cache_key: None,
            mime_type: None,
            cache_hit: false,
            fallback_reason: Some(reason),
        }),
    }
}

fn find_voice_silk_bytes(
    handle: &SessionHandle,
    session_id: &str,
    local_id: Option<i64>,
    server_id: Option<i64>,
    client_msg_id: Option<&str>,
) -> Result<Option<Vec<u8>>, AppError> {
    // 1. 优先 media_*.db SQL WHERE 条件下推
    if let Some(blob) = handle
        .db
        .read_voice_silk_blob(Some(session_id), local_id, server_id)?
    {
        return Ok(Some(blob));
    }
    if server_id.is_some()
        && local_id.is_some()
        && let Some(blob) = handle
            .db
            .read_voice_silk_blob(Some(session_id), None, server_id)?
    {
        return Ok(Some(blob));
    }
    if local_id.is_some()
        && server_id.is_some()
        && let Some(blob) = handle
            .db
            .read_voice_silk_blob(Some(session_id), local_id, None)?
    {
        return Ok(Some(blob));
    }
    if server_id.is_some()
        && let Some(blob) = handle.db.read_voice_silk_blob(None, None, server_id)?
    {
        return Ok(Some(blob));
    }

    // 2. 缺失回退本地语音文件（仅在 source_account_dir 安全边界内只读探测）
    if let Some(cid) = client_msg_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        && let Some(att) = handle.db.resolve_hardlink_by_md5(cid)?
        && att.exists_locally
        && let Some(path) = att.resolved_path.as_deref()
        && path.is_file()
    {
        let bytes = fs::read(path).map_err(|err| {
            AppError::media_error(
                format!("读取本地语音文件失败: {err}"),
                "请检查微信源目录读取权限。",
            )
        })?;
        if !bytes.is_empty() {
            return Ok(Some(bytes));
        }
    }

    if let Some(source_root) = handle.source_account_dir.as_deref()
        && let Some(voice_path) =
            probe_local_voice_file(source_root, local_id, server_id, client_msg_id)
    {
        let bytes = fs::read(&voice_path).map_err(|err| {
            AppError::media_error(
                format!("读取本地语音文件失败: {err}"),
                "请检查微信源目录读取权限。",
            )
        })?;
        if !bytes.is_empty() {
            return Ok(Some(bytes));
        }
    }

    Ok(None)
}

/// 校验白名单缓存键并从当前激活账号的 `media-cache/` 读取已解码二进制字节流。
pub fn read_cached_media_bytes(
    state: &ViewerState,
    cache_key: &str,
) -> Result<Vec<u8>, AppError> {
    let paths = resolve_paths_or_err()?;
    let (_read_guard, handle) = acquire_session_with_paths(&paths, state, None, true)?;
    let (bytes, _mime) = handle.media_cache.read_cached_bytes(cache_key)?;
    Ok(bytes)
}

/// 使用指定 [`ConfigPaths`] 经白名单校验读取账号 `media-cache/` 原始字节流。
pub fn read_cached_media_bytes_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    cache_key: &str,
) -> Result<Vec<u8>, AppError> {
    let (_read_guard, handle) = acquire_session_with_paths(paths, state, None, false)?;
    let (bytes, _mime) = handle.media_cache.read_cached_bytes(cache_key)?;
    Ok(bytes)
}

/// 将已缓存解码媒体安全另存为受控外部本地路径（使用默认全局配置路径）。
pub fn save_cached_media_to_path(
    state: &ViewerState,
    input: &SaveCachedMediaInput,
) -> Result<SaveCachedMediaResult, AppError> {
    let paths = resolve_paths_or_err()?;
    save_cached_media_to_path_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 将账号 `media-cache/` 内已解码媒体原子另存为受控外部路径，
/// 严格拒绝写入 `workspace`（含 `db/`、`vault.dpapi`、`fts.db`、`media-cache/`）、`xwechat_files` 等受保护目录。
pub fn save_cached_media_to_path_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &SaveCachedMediaInput,
    allow_system_kvcomm: bool,
) -> Result<SaveCachedMediaResult, AppError> {
    let account_override = match input.account_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            validate_account_id(id)?;
            Some(id)
        }
        None => None,
    };

    let dest_raw = input
        .destination_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::invalid_argument(
                "未指定另存为目标文件路径。",
                "请选择有效的本地保存路径。",
            )
        })?;
    if dest_raw.contains('\0') {
        return Err(AppError::invalid_argument(
            "目标文件路径包含非法空字符。",
            "请选择有效的本地保存路径。",
        ));
    }

    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    if let Some(expected_id) = account_override
        && handle.account_id != expected_id
    {
        return Err(AppError::invalid_argument(
            "请求的账号标识与当前激活浏览账号不一致。",
            "请先切换激活账号后再执行缓存媒体另存为。",
        ));
    }
    let (bytes, _mime) = handle.media_cache.read_cached_bytes(&input.cache_key)?;

    let protected_roots = collect_protected_roots(&handle);
    let target = validate_safe_save_destination(Path::new(dest_raw), &protected_roots)?;
    let parent = target.parent().ok_or_else(|| {
        AppError::invalid_argument(
            "目标保存路径缺少有效父目录。",
            "请选择包含有效上级目录的保存路径。",
        )
    })?;
    fs::create_dir_all(parent).map_err(|err| {
        AppError::media_error(
            format!("创建另存为目标目录失败: {err}"),
            "请检查目标文件夹写入权限。",
        )
    })?;

    write_saved_media_atomic(&target, &bytes)?;
    let byte_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(SaveCachedMediaResult {
        saved: true,
        cancelled: false,
        saved_path: Some(target.to_string_lossy().into_owned()),
        byte_len,
    })
}

fn collect_protected_roots(handle: &SessionHandle) -> Vec<PathBuf> {
    let mut protected_roots: Vec<PathBuf> = vec![handle.workspace_dir.clone()];
    if let Some(src_dir) = handle.source_account_dir.as_ref() {
        protected_roots.push(src_dir.clone());
    }
    if let Ok((meta, _)) =
        read_vault_metadata_and_media_keys(&handle.workspace_dir, &handle.account_id)
    {
        let db_raw = meta.db_storage_dir.trim();
        if !db_raw.is_empty() {
            protected_roots.push(PathBuf::from(db_raw));
        }
        if let Some(xw_raw) = meta
            .xwechat_files_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            protected_roots.push(PathBuf::from(xw_raw));
        }
    }
    protected_roots
}

fn ensure_no_forbidden_wechat_segment(path: &Path) -> Result<(), AppError> {
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            let lower = seg.to_string_lossy().trim().to_ascii_lowercase();
            if lower == "xwechat_files" || lower == "db_storage" {
                return Err(AppError::invalid_argument(
                    "红线拦截：严禁将缓存媒体另存到 `xwechat_files` 或 `db_storage` 微信源数据目录内。",
                    "请选择微信数据目录与工作区之外的独立目录（如桌面或下载目录）。",
                ));
            }
        }
    }
    Ok(())
}

fn validate_safe_save_destination(
    dest: &Path,
    protected_roots: &[PathBuf],
) -> Result<PathBuf, AppError> {
    let raw_str = dest.to_string_lossy();
    let trimmed = raw_str.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(AppError::invalid_argument(
            "另存为目标路径不能为空或包含非法空字符。",
            "请选择明确的本地绝对保存路径。",
        ));
    }
    if trimmed.starts_with(r"\\.\")
        || trimmed
            .to_ascii_uppercase()
            .starts_with(r"\\?\GLOBALROOT")
    {
        return Err(AppError::invalid_argument(
            format!("另存为目标路径不允许使用 Win32 设备命名空间：{trimmed}"),
            "请选择常规本地磁盘文件夹。",
        ));
    }
    if !dest.is_absolute() {
        return Err(AppError::invalid_argument(
            "另存为目标路径必须为绝对路径。",
            "请选择桌面或下载文件夹等完整绝对路径。",
        ));
    }
    if dest
        .components()
        .any(|c| matches!(c, Component::ParentDir) || matches!(c, Component::Normal(s) if s == ".."))
    {
        return Err(AppError::invalid_argument(
            "另存为目标路径不允许包含 `..` 路径穿越段。",
            "请选择明确的目标文件夹与文件名。",
        ));
    }
    ensure_no_forbidden_wechat_segment(dest)?;

    let file_name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .ok_or_else(|| {
            AppError::invalid_argument(
                "另存为目标路径缺少合法文件名。",
                "请为保存文件指定有效文件名与扩展名。",
            )
        })?;
    let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(AppError::invalid_argument(
            "另存为目标路径必须包含明确目录。",
            "请选择桌面或图片文件夹等独立输出目录。",
        ));
    };

    if let Ok(meta) = fs::symlink_metadata(dest) {
        if meta.file_type().is_symlink() {
            return Err(AppError::invalid_argument(
                "安全拦截：拒绝覆盖符号链接目标文件。",
                "请选择普通实体文件或新文件名。",
            ));
        }
        if meta.is_dir() {
            return Err(AppError::invalid_argument(
                "另存为目标路径指向目录而非文件。",
                "请在目录后补全保存文件名。",
            ));
        }
    }

    let resolved_dest = resolve_lexical_or_canonical_dest(parent, file_name)?;
    ensure_no_forbidden_wechat_segment(&resolved_dest)?;
    let norm_dest = normalize_compare_path(&resolved_dest);

    for protected in protected_roots {
        if protected.as_os_str().is_empty() {
            continue;
        }
        let norm_prot = normalize_compare_path(protected);
        if norm_dest == norm_prot || norm_dest.starts_with(&norm_prot) {
            return Err(AppError::invalid_argument(
                "红线拦截：严禁将缓存媒体另存到 workspace、db、vault.dpapi、fts.db 或 xwechat_files 受保护目录内。",
                "请选择微信数据目录与工作区之外的独立目录（如桌面或下载目录）。",
            ));
        }
    }

    Ok(resolved_dest)
}

fn resolve_lexical_or_canonical_dest(parent: &Path, file_name: &str) -> Result<PathBuf, AppError> {
    let mut probe = parent.to_path_buf();
    let mut suffix_parts: Vec<String> = Vec::new();
    while !probe.exists() {
        if let Some(part) = probe.file_name().and_then(|s| s.to_str()) {
            suffix_parts.push(part.to_owned());
        }
        let Some(next) = probe.parent() else {
            break;
        };
        probe = next.to_path_buf();
    }

    if probe.exists() {
        if let Ok(meta) = fs::symlink_metadata(&probe)
            && meta.file_type().is_symlink()
        {
            return Err(AppError::invalid_argument(
                "安全拦截：拒绝通过符号链接目录写入文件。",
                "请选择非符号链接的真实目标目录。",
            ));
        }
        if let Ok(mut canonical_base) = fs::canonicalize(&probe) {
            for part in suffix_parts.iter().rev() {
                canonical_base.push(part);
            }
            canonical_base.push(file_name);
            return Ok(canonical_base);
        }
    }

    Ok(parent.join(file_name))
}

fn normalize_compare_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw_cow = resolved.to_string_lossy();
    let mut raw = if let Some(stripped) = raw_cow.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{stripped}")
    } else if let Some(stripped) = raw_cow.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw_cow.into_owned()
    };
    #[cfg(windows)]
    {
        raw = raw.replace('/', "\\").to_ascii_lowercase();
    }
    PathBuf::from(raw)
}

fn open_exclusive_save_temp_file(target: &Path) -> Result<(PathBuf, File), AppError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    for _ in 0..64_u8 {
        let seq = SAVE_MEDIA_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".chatfolio_save_{pid}_{seq}_{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(AppError::media_error(
                    format!("创建临时保存文件失败: {err}"),
                    "请检查目标目录写入权限。",
                ));
            }
        }
    }

    Err(AppError::media_error(
        "分配唯一临时保存文件名失败。",
        "请稍后重试另存为操作。",
    ))
}

fn write_saved_media_atomic(target: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let (tmp_path, mut file) = open_exclusive_save_temp_file(target)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::media_error(
            format!("写入临时保存文件失败: {err}"),
            "请检查目标磁盘剩余空间与写入权限。",
        ));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::media_error(
            format!("落盘保存文件失败: {err}"),
            "请检查目标文件是否被其他程序占用。",
        ));
    }
    Ok(())
}

fn copy_saved_file_streaming_atomic(src: &Path, target: &Path) -> Result<u64, AppError> {
    let mut reader = File::open(src).map_err(|err| {
        AppError::media_error(
            format!("只读打开源附件文件失败: {err}"),
            "请确认源文件未被其他程序独占或清理。",
        )
    })?;
    let (tmp_path, mut tmp_file) = open_exclusive_save_temp_file(target)?;
    let mut buf = vec![0_u8; 65_536];
    let mut copied = 0_u64;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(err) = tmp_file.write_all(&buf[..n]) {
                    drop(tmp_file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AppError::media_error(
                        format!("流式写入临时保存文件失败: {err}"),
                        "请检查目标磁盘剩余空间与写入权限。",
                    ));
                }
                copied = copied.saturating_add(u64::try_from(n).unwrap_or(0));
            }
            Err(err) => {
                drop(tmp_file);
                let _ = fs::remove_file(&tmp_path);
                return Err(AppError::media_error(
                    format!("流式读取源附件文件失败: {err}"),
                    "请检查源文件磁盘读取状态。",
                ));
            }
        }
    }

    if let Err(err) = tmp_file.sync_all() {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::media_error(
            format!("同步临时保存文件失败: {err}"),
            "请检查目标磁盘写入权限。",
        ));
    }
    drop(tmp_file);

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::media_error(
            format!("落盘保存附件文件失败: {err}"),
            "请检查目标文件是否被其他程序占用。",
        ));
    }
    Ok(copied)
}

// ---------------------------------------------------------------------------
// 4b. add-video-file 受控视频流协议（chatfolio-media://）与文件附件安全操作
// ---------------------------------------------------------------------------

const DANGEROUS_ATTACHMENT_EXTENSIONS: &[&str] = &[
    "exe", "msi", "msp", "bat", "cmd", "com", "scr", "pif", "ps1", "psm1", "psd1", "vbs", "vbe",
    "js", "jse", "wsf", "wsh", "hta", "cpl", "msc", "lnk", "url", "reg", "inf", "jar", "appx",
    "msix", "dll", "sys", "drv", "ocx", "chm", "iso", "img", "vhd", "vhdx", "scf", "library-ms",
    "search-ms", "settingcontent-ms", "application", "svg", "html", "htm", "py", "pyw",
];

/// 按需探测本地视频原文件并注册一次性受控流令牌；若原片缺失则自动回退本地缩略图解码。
pub fn resolve_viewer_video(
    state: &ViewerState,
    input: &ResolveViewerVideoInput,
) -> Result<ResolvedVideoDto, AppError> {
    let paths = resolve_paths_or_err()?;
    resolve_viewer_video_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 解析本地视频原片与流媒体令牌（或回退缩略图）。
pub fn resolve_viewer_video_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerVideoInput,
    allow_system_kvcomm: bool,
) -> Result<ResolvedVideoDto, AppError> {
    let clean_md5 = validate_optional_hex_identifier(input.md5.as_deref(), "MD5")?;
    if clean_md5.is_none() {
        return Err(AppError::invalid_argument(
            "视频消息缺少合法 MD5 标识，无法探测本地视频文件。",
            "请确认消息记录中包含有效的十六进制视频 MD5。",
        ));
    }
    let (_read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    let (video_opt, mut thumb_opt) = handle
        .db
        .probe_local_video_candidates(clean_md5.as_deref(), input.timestamp)?;

    if let Some(video_path) = video_opt
        && let Ok(meta) = fs::symlink_metadata(&video_path)
        && !meta.file_type().is_symlink()
        && meta.is_file()
        && meta.len() > 0
    {
        let mime = infer_video_mime_type(&video_path);
        let file_size = meta.len();
        let token = state.register_video_stream_token(VideoStreamEntry {
            account_id: handle.account_id.clone(),
            file_path: video_path,
            allowed_root: handle.source_account_dir.clone(),
            mime_type: mime,
        });
        let stream_url = build_video_stream_url(&token);
        return Ok(ResolvedVideoDto {
            status: "stream_ready".to_owned(),
            stream_url: Some(stream_url),
            mime_type: Some(mime.to_owned()),
            file_size: Some(file_size),
            thumb_cache_key: None,
            thumb_mime_type: None,
            reason: None,
        });
    }

    if thumb_opt.is_none()
        && let Some(md5_hex) = clean_md5.as_deref()
    {
        thumb_opt = handle.db.probe_local_thumbnail_by_md5(md5_hex)?;
    }

    if let Some(thumb_path) = thumb_opt {
        let _decode_permit = state.acquire_decode_permit();
        let fallback = decode_fallback_thumbnail_file(
            state,
            &handle,
            ViewerImageKind::Image,
            &thumb_path,
            "本地未找到视频源文件（可能已被微信清理），已降级展示本地缩略图。".to_owned(),
        );
        return Ok(ResolvedVideoDto {
            status: "fallback_thumbnail".to_owned(),
            stream_url: None,
            mime_type: None,
            file_size: None,
            thumb_cache_key: fallback.cache_key,
            thumb_mime_type: fallback.mime_type,
            reason: fallback.fallback_reason,
        });
    }

    Ok(ResolvedVideoDto {
        status: "not_found".to_owned(),
        stream_url: None,
        mime_type: None,
        file_size: None,
        thumb_cache_key: None,
        thumb_mime_type: None,
        reason: Some("本地未找到该视频文件与缩略图（纯离线只读，不请求远端视频）。".to_owned()),
    })
}

fn build_video_stream_url(token: &str) -> String {
    #[cfg(windows)]
    {
        format!("http://chatfolio-media.localhost/video/{token}")
    }
    #[cfg(not(windows))]
    {
        format!("chatfolio-media://localhost/video/{token}")
    }
}

fn infer_video_mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        _ => "video/mp4",
    }
}

/// 处理自定义 `chatfolio-media://` 视频流协议请求（强制校验令牌、读守卫与有界 HTTP `Range` 分片）。
pub fn handle_video_protocol_request(
    state: &ViewerState,
    req: &tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{Method, StatusCode, header};

    let method = req.method();
    if method != Method::GET && method != Method::HEAD {
        return build_video_status_response(StatusCode::METHOD_NOT_ALLOWED, None);
    }

    let raw_path = req.uri().path();
    let trimmed = raw_path.split('?').next().unwrap_or(raw_path);
    let Some(token) = trimmed.strip_prefix("/video/") else {
        return build_video_status_response(StatusCode::NOT_FOUND, None);
    };
    if token.len() != 32 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return build_video_status_response(StatusCode::BAD_REQUEST, None);
    }

    let Some(entry) = state.lookup_video_stream_token(token) else {
        return build_video_status_response(StatusCode::NOT_FOUND, None);
    };

    let Some(_read_guard) = state.try_acquire_read_guard(&entry.account_id) else {
        return build_video_status_response(StatusCode::SERVICE_UNAVAILABLE, None);
    };

    let Ok(meta) = fs::symlink_metadata(&entry.file_path) else {
        return build_video_status_response(StatusCode::NOT_FOUND, None);
    };
    let file_size = meta.len();
    if meta.file_type().is_symlink() || !meta.is_file() || file_size == 0 {
        return build_video_status_response(StatusCode::NOT_FOUND, None);
    }
    if let Some(root) = entry.allowed_root.as_deref() {
        let Ok(canon_root) = fs::canonicalize(root) else {
            return build_video_status_response(StatusCode::NOT_FOUND, None);
        };
        let Ok(canon_file) = fs::canonicalize(&entry.file_path) else {
            return build_video_status_response(StatusCode::NOT_FOUND, None);
        };
        if !canon_file.starts_with(&canon_root) {
            return build_video_status_response(StatusCode::FORBIDDEN, None);
        }
    }

    let is_head = method == Method::HEAD;
    if let Some(range_val) = req.headers().get(header::RANGE) {
        let Ok(range_str) = range_val.to_str() else {
            return build_video_status_response(
                StatusCode::RANGE_NOT_SATISFIABLE,
                Some(format!("bytes */{file_size}")),
            );
        };
        let Ok(Some((start, raw_end))) = parse_single_byte_range(range_str, file_size) else {
            return build_video_status_response(
                StatusCode::RANGE_NOT_SATISFIABLE,
                Some(format!("bytes */{file_size}")),
            );
        };
        let max_end = start
            .saturating_add(VIDEO_STREAM_MAX_CHUNK_BYTES.saturating_sub(1))
            .min(file_size - 1);
        let end = raw_end.min(max_end);
        let chunk_len = end.saturating_sub(start).saturating_add(1);
        let body = if is_head {
            Vec::new()
        } else {
            let Ok(bytes) = read_file_slice(&entry.file_path, start, chunk_len) else {
                return build_video_status_response(StatusCode::NOT_FOUND, None);
            };
            bytes
        };
        return build_video_data_response(
            StatusCode::PARTIAL_CONTENT,
            entry.mime_type,
            body,
            Some(format!("bytes {start}-{end}/{file_size}")),
            chunk_len,
        );
    }

    if is_head || file_size <= VIDEO_FULL_GET_MAX_BYTES {
        let body = if is_head {
            Vec::new()
        } else {
            let Ok(bytes) = read_file_slice(&entry.file_path, 0, file_size) else {
                return build_video_status_response(StatusCode::NOT_FOUND, None);
            };
            bytes
        };
        return build_video_data_response(
            StatusCode::OK,
            entry.mime_type,
            body,
            None,
            file_size,
        );
    }

    build_video_status_response(
        StatusCode::RANGE_NOT_SATISFIABLE,
        Some(format!("bytes */{file_size}")),
    )
}

fn parse_single_byte_range(header_val: &str, file_size: u64) -> Result<Option<(u64, u64)>, ()> {
    if file_size == 0 {
        return Err(());
    }
    let trimmed = header_val.trim();
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Err(());
    };
    if spec.contains(',') {
        return Err(());
    }
    let Some((start_raw, end_raw)) = spec.split_once('-') else {
        return Err(());
    };
    let start_str = start_raw.trim();
    let end_str = end_raw.trim();

    if start_str.is_empty() {
        let suffix_len = end_str.parse::<u64>().map_err(|_| ())?;
        if suffix_len == 0 {
            return Err(());
        }
        let start = file_size.saturating_sub(suffix_len);
        return Ok(Some((start, file_size - 1)));
    }

    let start = start_str.parse::<u64>().map_err(|_| ())?;
    if start >= file_size {
        return Err(());
    }
    let end = if end_str.is_empty() {
        file_size - 1
    } else {
        let parsed_end = end_str.parse::<u64>().map_err(|_| ())?;
        if parsed_end < start {
            return Err(());
        }
        parsed_end.min(file_size - 1)
    };
    Ok(Some((start, end)))
}

fn read_file_slice(path: &Path, start: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let target_len = usize::try_from(len).map_err(|_| {
        std::io::Error::new(ErrorKind::InvalidInput, "video chunk length exceeds platform usize")
    })?;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0_u8; target_len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn build_video_status_response(
    status: tauri::http::StatusCode,
    content_range: Option<String>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{Response, header};

    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    builder.body(Vec::new()).unwrap_or_else(|_| Response::new(Vec::new()))
}

fn build_video_data_response(
    status: tauri::http::StatusCode,
    mime_type: &str,
    body: Vec<u8>,
    content_range: Option<String>,
    content_len: u64,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{Response, header};

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, content_len.to_string());
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    builder.body(body).unwrap_or_else(|_| Response::new(Vec::new()))
}

/// 探测当前账号只读源目录内的文件附件元信息与安全可打开状态（绝不返回盘符绝对路径）。
pub fn resolve_viewer_attachment(
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
) -> Result<ResolvedAttachmentDto, AppError> {
    let paths = resolve_paths_or_err()?;
    resolve_viewer_attachment_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 探测当前账号只读源目录内的文件附件元信息与可执行扩展名拦截状态。
pub fn resolve_viewer_attachment_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
    allow_system_kvcomm: bool,
) -> Result<ResolvedAttachmentDto, AppError> {
    let (_read_guard, handle, probed_opt, display_name) =
        locate_viewer_attachment_file(paths, state, input, allow_system_kvcomm)?;

    let Some(file_path) = probed_opt else {
        let (_, _, _) = check_attachment_open_safety(Path::new(&display_name), &display_name);
        return Ok(ResolvedAttachmentDto {
            exists_locally: false,
            file_name: display_name,
            relative_path: None,
            file_size: None,
            extension: None,
            can_direct_open: false,
            open_block_reason: Some("本地未找到该文件附件（纯离线只读，不联网下载）。".to_owned()),
        });
    };

    let rel_path = compute_sanitized_relative_path(handle.source_account_dir.as_deref(), &file_path);
    let file_size = fs::metadata(&file_path).ok().map(|m| m.len());
    let (ext, can_direct_open, open_block_reason) =
        check_attachment_open_safety(&file_path, &display_name);

    Ok(ResolvedAttachmentDto {
        exists_locally: true,
        file_name: display_name,
        relative_path: rel_path,
        file_size,
        extension: ext,
        can_direct_open,
        open_block_reason,
    })
}

/// 在系统资源管理器中选中定位本地只读文件附件所在位置（不触发执行）。
pub fn reveal_viewer_attachment(
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
) -> Result<AttachmentActionResult, AppError> {
    let paths = resolve_paths_or_err()?;
    reveal_viewer_attachment_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 在系统资源管理器中定位文件附件。
pub fn reveal_viewer_attachment_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
    allow_system_kvcomm: bool,
) -> Result<AttachmentActionResult, AppError> {
    let (_read_guard, _handle, probed_opt, display_name) =
        locate_viewer_attachment_file(paths, state, input, allow_system_kvcomm)?;
    let Some(file_path) = probed_opt else {
        return Err(AppError::media_not_found(
            format!("本地未找到文件附件 `{display_name}`。"),
            "ChatFolio 坚持纯离线只读原则，无法自动下载缺失附件。",
        ));
    };

    let clean_path = prepare_clean_shell_path(&file_path)?;
    spawn_explorer_reveal(&clean_path)?;
    Ok(AttachmentActionResult {
        ok: true,
        message: format!("已在系统文件管理器中定位：{display_name}"),
    })
}

/// 经危险可执行扩展名黑名单二次校验后，使用系统默认查看程序安全打开只读文件附件（禁用 `cmd /C start`）。
pub fn open_viewer_attachment(
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
) -> Result<AttachmentActionResult, AppError> {
    let paths = resolve_paths_or_err()?;
    open_viewer_attachment_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 对附件执行黑名单校验并按条件交由系统打开。
pub fn open_viewer_attachment_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
    allow_system_kvcomm: bool,
) -> Result<AttachmentActionResult, AppError> {
    let (_read_guard, _handle, probed_opt, display_name) =
        locate_viewer_attachment_file(paths, state, input, allow_system_kvcomm)?;
    let Some(file_path) = probed_opt else {
        return Err(AppError::media_not_found(
            format!("本地未找到文件附件 `{display_name}`。"),
            "ChatFolio 坚持纯离线只读原则，无法自动下载缺失附件。",
        ));
    };

    let (_, can_open, block_reason) = check_attachment_open_safety(&file_path, &display_name);
    if !can_open {
        return Err(AppError::invalid_argument(
            block_reason.unwrap_or_else(|| "安全策略拦截：该文件类型禁止直接运行或打开。".to_owned()),
            "为防止执行潜在恶意脚本或二进制程序，请改用「在资源管理器中定位」或「另存副本」查看。",
        ));
    }

    let clean_path = prepare_clean_shell_path(&file_path)?;
    spawn_safe_default_open(&clean_path)?;
    Ok(AttachmentActionResult {
        ok: true,
        message: format!("已交由系统默认程序打开：{display_name}"),
    })
}

/// 将只读源目录内的文件附件流式原子另存到 `xwechat_files` 与 `workspace` 之外的受控目标路径。
pub fn save_viewer_attachment_to_path(
    state: &ViewerState,
    input: &SaveViewerAttachmentInput,
) -> Result<SaveCachedMediaResult, AppError> {
    let paths = resolve_paths_or_err()?;
    save_viewer_attachment_to_path_with_paths(&paths, state, input, true)
}

/// 使用指定 [`ConfigPaths`] 流式原子另存文件附件副本到安全外部路径。
pub fn save_viewer_attachment_to_path_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &SaveViewerAttachmentInput,
    allow_system_kvcomm: bool,
) -> Result<SaveCachedMediaResult, AppError> {
    let dest_raw = input
        .destination_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::invalid_argument(
                "未指定附件另存为目标路径。",
                "请选择有效的本地保存路径。",
            )
        })?;
    if dest_raw.contains('\0') {
        return Err(AppError::invalid_argument(
            "目标文件路径包含非法空字符。",
            "请选择有效的本地保存路径。",
        ));
    }

    let probe_input = ResolveViewerAttachmentInput {
        md5: input.md5.clone(),
        file_name: input.file_name.clone(),
        timestamp: input.timestamp,
    };
    let (_read_guard, handle, probed_opt, display_name) =
        locate_viewer_attachment_file(paths, state, &probe_input, allow_system_kvcomm)?;
    let Some(src_path) = probed_opt else {
        return Err(AppError::media_not_found(
            format!("本地未找到文件附件 `{display_name}`。"),
            "ChatFolio 坚持纯离线只读原则，无法另存缺失附件。",
        ));
    };

    let protected_roots = collect_protected_roots(&handle);
    let target = validate_safe_save_destination(Path::new(dest_raw), &protected_roots)?;
    let parent = target.parent().ok_or_else(|| {
        AppError::invalid_argument(
            "目标保存路径缺少有效父目录。",
            "请选择包含有效上级目录的保存路径。",
        )
    })?;
    fs::create_dir_all(parent).map_err(|err| {
        AppError::media_error(
            format!("创建另存为目标目录失败: {err}"),
            "请检查目标文件夹写入权限。",
        )
    })?;

    let byte_len = copy_saved_file_streaming_atomic(&src_path, &target)?;
    Ok(SaveCachedMediaResult {
        saved: true,
        cancelled: false,
        saved_path: Some(target.to_string_lossy().into_owned()),
        byte_len,
    })
}

fn locate_viewer_attachment_file(
    paths: &ConfigPaths,
    state: &ViewerState,
    input: &ResolveViewerAttachmentInput,
    allow_system_kvcomm: bool,
) -> Result<(AccountReadGuard, SessionHandle, Option<PathBuf>, String), AppError> {
    let clean_md5 = validate_optional_hex_identifier(input.md5.as_deref(), "MD5")?;
    let raw_name = input
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if clean_md5.is_none() && raw_name.is_none() {
        return Err(AppError::invalid_argument(
            "文件附件的 MD5 与文件名不能同时为空。",
            "请至少提供有效的文件 MD5 或原始文件名。",
        ));
    }

    let (read_guard, handle) =
        acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
    let probed = handle.db.probe_local_file_attachment(
        clean_md5.as_deref(),
        raw_name,
        input.timestamp,
    )?;

    let display_name = raw_name
        .map(ToOwned::to_owned)
        .or_else(|| {
            probed
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "未命名附件".to_owned());

    Ok((read_guard, handle, probed, display_name))
}

fn compute_sanitized_relative_path(
    source_root: Option<&Path>,
    resolved_file: &Path,
) -> Option<String> {
    let root = source_root?;
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_file = fs::canonicalize(resolved_file).unwrap_or_else(|_| resolved_file.to_path_buf());
    let rel = canon_file.strip_prefix(&canon_root).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(seg) = comp {
            parts.push(seg.to_string_lossy().into_owned());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn check_attachment_open_safety(
    file_path: &Path,
    display_name: &str,
) -> (Option<String>, bool, Option<String>) {
    let path_ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let name_ext = Path::new(display_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let primary_ext = path_ext.clone().or_else(|| name_ext.clone());
    for candidate in [path_ext.as_deref(), name_ext.as_deref()].into_iter().flatten() {
        if DANGEROUS_ATTACHMENT_EXTENSIONS.contains(&candidate) {
            return (
                primary_ext,
                false,
                Some(format!(
                    "安全拦截：可执行/脚本高风险扩展名 `.{candidate}` 禁止从应用内直接打开。"
                )),
            );
        }
    }

    if let Some(ext) = primary_ext {
        (Some(ext), true, None)
    } else {
        (
            None,
            false,
            Some("安全拦截：无扩展名的未知附件文件禁止从应用内直接打开。".to_owned()),
        )
    }
}

fn prepare_clean_shell_path(path: &Path) -> Result<PathBuf, AppError> {
    let canonical = fs::canonicalize(path).map_err(|err| {
        AppError::media_not_found(
            format!("规范化目标路径失败: {err}"),
            "请确认本地附件文件真实存在且未被移除。",
        )
    })?;
    let raw_cow = canonical.to_string_lossy();
    let clean_str = if let Some(rest) = raw_cow.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw_cow.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw_cow.into_owned()
    };
    if clean_str.contains(['"', '\0', '\r', '\n']) {
        return Err(AppError::invalid_argument(
            "安全拦截：目标路径包含非法引号或控制字符。",
            "请改用「另存副本」将附件保存到标准文件夹后打开。",
        ));
    }
    Ok(PathBuf::from(clean_str))
}

#[cfg(windows)]
fn spawn_explorer_reveal(clean_path: &Path) -> Result<(), AppError> {
    use std::os::windows::process::CommandExt as _;

    let path_str = clean_path.to_string_lossy();
    let mut cmd = Command::new("explorer.exe");
    cmd.raw_arg(format!("/select,\"{path_str}\""));
    cmd.spawn().map(|_| ()).map_err(|err| {
        AppError::media_error(
            format!("拉起系统资源管理器失败: {err}"),
            "请检查 Windows 资源管理器状态或改用另存副本。",
        )
    })
}

#[cfg(not(windows))]
fn spawn_explorer_reveal(clean_path: &Path) -> Result<(), AppError> {
    let parent = clean_path.parent().unwrap_or(clean_path);
    Command::new("xdg-open")
        .arg(parent)
        .spawn()
        .map(|_| ())
        .map_err(|err| {
            AppError::media_error(
                format!("打开所在目录失败: {err}"),
                "请检查桌面环境文件管理器。",
            )
        })
}

#[cfg(windows)]
fn spawn_safe_default_open(clean_path: &Path) -> Result<(), AppError> {
    Command::new("explorer.exe")
        .arg(clean_path)
        .spawn()
        .map(|_| ())
        .map_err(|err| {
            AppError::media_error(
                format!("调起系统默认查看程序失败: {err}"),
                "请改用「在资源管理器中定位」或「另存副本」。",
            )
        })
}

#[cfg(not(windows))]
fn spawn_safe_default_open(clean_path: &Path) -> Result<(), AppError> {
    Command::new("xdg-open")
        .arg(clean_path)
        .spawn()
        .map(|_| ())
        .map_err(|err| {
            AppError::media_error(
                format!("调起默认打开程序失败: {err}"),
                "请改用「在资源管理器中定位」或「另存副本」。",
            )
        })
}

// ---------------------------------------------------------------------------
// 5. 内部会话打开、路径边界校验与辅助函数
// ---------------------------------------------------------------------------

pub(crate) struct ResolvedAccountDb {
    pub(crate) account_id: String,
    pub(crate) workspace_dir: PathBuf,
    pub(crate) db: AccountDb,
    close_on_drop: bool,
    _read_guard: AccountReadGuard,
}

impl Drop for ResolvedAccountDb {
    fn drop(&mut self) {
        if self.close_on_drop {
            self.db.close_connections();
        }
    }
}

pub(crate) fn resolve_paths_or_err() -> Result<ConfigPaths, AppError> {
    config::resolve_config_paths().map_err(|msg| {
        AppError::config_error(msg, "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。")
    })
}

/// 解析目标账号（优先使用显式 `account_id_override`，为空时回退 `GlobalConfig.active_account_id`）
/// 并获取 `ViewerState` 账号只读守卫与可用 `AccountDb` 句柄。
pub(crate) fn resolve_active_account_and_db_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    account_id_override: Option<&str>,
    allow_system_kvcomm: bool,
) -> Result<ResolvedAccountDb, AppError> {
    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })?;

    let active_trimmed = cfg
        .active_account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let account_id = if let Some(explicit) = account_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        explicit.to_owned()
    } else if let Some(active) = active_trimmed {
        active.to_owned()
    } else {
        return Err(AppError::account_not_active());
    };

    validate_account_id(&account_id)?;

    if active_trimmed == Some(account_id.as_str()) {
        let (read_guard, handle) =
            acquire_session_with_paths(paths, state, None, allow_system_kvcomm)?;
        return Ok(ResolvedAccountDb {
            account_id: handle.account_id,
            workspace_dir: handle.workspace_dir,
            db: handle.db,
            close_on_drop: false,
            _read_guard: read_guard,
        });
    }

    let read_guard = state.acquire_read_guard(&account_id)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let effective_ffmpeg = state.resolve_effective_ffmpeg(cfg.ffmpeg_path.as_deref());
    let system_kvcomm_roots = state.resolve_system_kvcomm_roots(allow_system_kvcomm);
    let session = open_viewer_session(
        state,
        &workspace_dir,
        &account_id,
        effective_ffmpeg,
        None,
        system_kvcomm_roots,
    )?;
    Ok(ResolvedAccountDb {
        account_id: session.account_id,
        workspace_dir: session.workspace_dir,
        db: session.db,
        close_on_drop: true,
        _read_guard: read_guard,
    })
}

fn acquire_session_with_paths(
    paths: &ConfigPaths,
    state: &ViewerState,
    source_account_dir_override: Option<PathBuf>,
    allow_system_kvcomm: bool,
) -> Result<(AccountReadGuard, SessionHandle), AppError> {
    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })?;

    let Some(account_id) = cfg
        .active_account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return Err(AppError::account_not_active());
    };

    validate_account_id(&account_id)?;
    let read_guard = state.acquire_read_guard(&account_id)?;

    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let effective_ffmpeg = state.resolve_effective_ffmpeg(cfg.ffmpeg_path.as_deref());
    let system_kvcomm_roots = state.resolve_system_kvcomm_roots(allow_system_kvcomm);

    // 1. 短持锁尝试复用既有 ViewerSession
    {
        let guard = state.lock_inner();
        if let Some(session) = guard.session.as_ref()
            && session.matches(
                &account_id,
                &workspace_dir,
                effective_ffmpeg.path.as_deref(),
                effective_ffmpeg.source,
                &system_kvcomm_roots,
            )
            && (source_account_dir_override.is_none()
                || session.source_account_dir == source_account_dir_override)
        {
            return Ok((read_guard, session.to_handle()));
        }
    }

    // 2. 锁外完成磁盘扫描、DPAPI 只读元数据解封与 AccountDb 初始化
    let new_session = open_viewer_session(
        state,
        &workspace_dir,
        &account_id,
        effective_ffmpeg,
        source_account_dir_override,
        system_kvcomm_roots,
    )?;

    // 3. 短持锁装填或复用并发读者刚建立的同配置会话，旧连接在锁外关闭
    let (handle, obsolete_session) = {
        let mut guard = state.lock_inner();
        if let Some(existing) = guard.session.as_ref()
            && existing.matches(
                &new_session.account_id,
                &new_session.workspace_dir,
                new_session.ffmpeg_path.as_deref(),
                new_session.ffmpeg_source,
                &new_session.system_kvcomm_roots,
            )
            && existing.source_account_dir == new_session.source_account_dir
        {
            (existing.to_handle(), Some(new_session))
        } else {
            let handle = new_session.to_handle();
            let prev = guard.session.replace(new_session);
            (handle, prev)
        }
    };

    if let Some(old) = obsolete_session {
        old.db.close_connections();
        drop(old);
    }

    Ok((read_guard, handle))
}

fn open_viewer_session(
    state: &ViewerState,
    workspace_dir: &Path,
    account_id: &str,
    effective_ffmpeg: EffectiveFfmpeg,
    source_account_dir_override: Option<PathBuf>,
    system_kvcomm_roots: Vec<PathBuf>,
) -> Result<ViewerSession, AppError> {
    let db_dir = workspace_dir
        .join("accounts")
        .join(account_id)
        .join("db");
    if !db_dir.is_dir() || !dir_contains_sqlite_db(&db_dir) {
        return Err(AppError::decrypted_db_missing());
    }
    state.recover_wal_patches(&db_dir)?;

    let (vault_meta, has_vault_v2_key, has_vault_emoticon_key) =
        match read_vault_metadata_and_media_keys(workspace_dir, account_id) {
            Ok((meta, media_keys)) => {
                let has_v2 = media_keys.v2_media_key.is_some();
                let has_em = media_keys.emoticon_key.is_some();
                drop(media_keys);
                (Some(meta), has_v2, has_em)
            }
            Err(_) => (None, false, false),
        };

    let (plain_wxid, plain_src_dir, _) = if vault_meta.is_none() {
        crate::setup::resolve_fallback_plaintext_identity(workspace_dir, account_id)
    } else {
        (None, None, false)
    };

    let wxid = vault_meta
        .as_ref()
        .map(|m| m.wxid.trim())
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                plain_wxid.unwrap_or_else(|| extract_wxid_from_account_id(account_id))
            },
            ToOwned::to_owned,
        );

    let source_account_dir = source_account_dir_override
        .or_else(|| {
            vault_meta
                .as_ref()
                .and_then(|meta| resolve_source_account_dir_from_vault(meta, account_id))
        })
        .or(plain_src_dir);

    let has_kvcomm_files = find_candidate_kvcomm_dir_with_roots(
        source_account_dir.as_deref(),
        &system_kvcomm_roots,
    )
    .is_some();

    let binding = AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.clone(),
        display_name: wxid.clone(),
        source_account_dir: source_account_dir.clone(),
        decrypted_db_dir: db_dir,
    };
    let db = AccountDb::open(binding)?;
    let inv = db.inventory();
    let has_any_db = inv.session_db.is_some()
        || inv.contact_db.is_some()
        || !inv.message_shards.is_empty()
        || !inv.media_shards.is_empty()
        || inv.head_image_db.is_some()
        || inv.hardlink_db.is_some()
        || inv.emoticon_db.is_some();
    if !has_any_db {
        db.close_connections();
        return Err(AppError::decrypted_db_missing());
    }

    let media_cache = AccountMediaCache::open(workspace_dir, account_id)?;

    Ok(ViewerSession {
        account_id: account_id.to_owned(),
        wxid,
        workspace_dir: workspace_dir.to_path_buf(),
        db,
        media_cache,
        source_account_dir,
        ffmpeg_path: effective_ffmpeg.path,
        ffmpeg_source: effective_ffmpeg.source,
        system_kvcomm_roots,
        verified_v2_key: None,
        verified_emoticon_key: None,
        has_vault_v2_key,
        has_vault_emoticon_key,
        has_kvcomm_files,
    })
}

fn is_top_level_xwechat_files_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("xwechat_files"))
}

fn looks_like_account_dir(path: &Path) -> bool {
    path.is_dir()
        && (path.join("db_storage").is_dir()
            || path.join("msg").is_dir()
            || path.join("FileStorage").is_dir())
}

pub(crate) fn resolve_source_account_dir_from_vault(
    meta: &VaultMetadata,
    account_id: &str,
) -> Option<PathBuf> {
    // 1. 优先从 `db_storage_dir` 推导精确账号目录，避免 `xwechat_files_dir` 指向顶层父目录时定位错位
    let db_storage_raw = meta.db_storage_dir.trim();
    if !db_storage_raw.is_empty() {
        let db_storage = Path::new(db_storage_raw);
        if db_storage
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("db_storage"))
            && let Some(parent) = db_storage.parent()
            && !is_top_level_xwechat_files_dir(parent)
            && (parent.join("db_storage").is_dir() || parent.join("msg").is_dir())
        {
            return Some(parent.to_path_buf());
        }
    }

    // 2. `db_storage_dir` 不可用时再回退检查 `xwechat_files_dir`（先查 `p.join(account_id)` 再看 `p` 本身）
    if let Some(raw) = meta
        .xwechat_files_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(raw);
        let nested = p.join(account_id);
        if nested.join("db_storage").is_dir() || nested.join("msg").is_dir() {
            return Some(nested);
        }
        if !is_top_level_xwechat_files_dir(&p) && looks_like_account_dir(&p) {
            return Some(p);
        }
        if nested.is_dir() {
            return Some(nested);
        }
        if p.is_dir() {
            return Some(p);
        }
    }

    None
}

fn default_system_xwechat_roots() -> Vec<PathBuf> {
    collect_system_xwechat_roots_from_envs(
        std::env::var_os("APPDATA").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

fn collect_system_xwechat_roots_from_envs(
    appdata: Option<&std::ffi::OsStr>,
    local_appdata: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for raw in [appdata, local_appdata].into_iter().flatten() {
        if raw.is_empty() {
            continue;
        }
        let candidate = PathBuf::from(raw).join("Tencent").join("xwechat");
        if !roots.contains(&candidate) {
            roots.push(candidate);
        }
    }
    roots
}

pub(crate) fn find_candidate_kvcomm_dir_with_roots(
    source_account_dir: Option<&Path>,
    system_xwechat_roots: &[PathBuf],
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(src) = source_account_dir {
        candidates.push(src.join("kvcomm"));
        candidates.push(src.join("net").join("kvcomm"));
        candidates.push(src.join("net_1").join("kvcomm"));
        candidates.push(src.to_path_buf());
        if let Some(parent) = src.parent() {
            candidates.push(parent.join("kvcomm"));
            candidates.push(parent.join("all_users").join("kvcomm"));
        }
    }
    for root in system_xwechat_roots {
        candidates.push(root.clone());
        candidates.push(root.join("all_users"));
    }

    let mut seen = HashSet::new();
    candidates.into_iter().find(|candidate| {
        seen.insert(candidate.clone())
            && candidate.is_dir()
            && find_kvcomm_statistic_files(candidate)
                .is_ok_and(|files| !files.is_empty())
    })
}

pub(crate) fn dir_contains_sqlite_db(dir: &Path) -> bool {
    dir_contains_sqlite_db_recursive(dir, 0)
}

fn dir_contains_sqlite_db_recursive(dir: &Path, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if dir_contains_sqlite_db_recursive(&path, depth + 1) {
                return true;
            }
        } else if path.is_file() && is_sqlite_main_db(&path) {
            return true;
        }
    }
    false
}

fn is_sqlite_main_db(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    if !ext.eq_ignore_ascii_case("db") {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    !lower.ends_with("-wal") && !lower.ends_with("-shm") && !lower.ends_with("-journal")
}

pub(crate) fn extract_wxid_from_account_id(account_id: &str) -> String {
    if account_id.starts_with("wxid_")
        && let Some((head, tail)) = account_id.rsplit_once('_')
        && tail.len() == 4
        && tail.bytes().all(|b| b.is_ascii_hexdigit())
        && head.starts_with("wxid_")
        && head.len() > "wxid_".len()
    {
        return head.to_owned();
    }
    account_id.to_owned()
}

pub(crate) fn validate_non_empty_identifier<'a>(raw: &'a str, label: &str) -> Result<&'a str, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(AppError::invalid_argument(
            format!("参数 {label} 不能为空或包含控制字符。"),
            format!("请传入合法的 {label} 标识后重试。"),
        ));
    }
    Ok(trimmed)
}

fn validate_safe_md5(raw: &str) -> Result<String, AppError> {
    validate_optional_hex_identifier(Some(raw), "MD5")?.ok_or_else(|| {
        AppError::invalid_argument(
            "媒体 MD5 标识格式非法。",
            "仅允许合法的十六进制 MD5 摘要字符串。",
        )
    })
}

fn validate_optional_hex_identifier(
    raw: Option<&str>,
    label: &str,
) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = trimmed.to_ascii_lowercase();
    if lower.len() > 64 || !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::invalid_argument(
            format!("媒体 {label} 标识格式非法。"),
            format!("仅允许合法的十六进制 {label} 字符串。"),
        ));
    }
    Ok(Some(lower))
}

fn validate_optional_record_data_id(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.len() > 64
        || trimmed.contains("..")
        || lower.contains("://")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(AppError::invalid_argument(
            "合并转发子媒体 record_data_id 格式非法。",
            "仅允许 64 位以内的字母、数字、`_- .` 安全标识，禁止路径穿越符。",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn is_thumbnail_filename(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    let stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    stem.ends_with("_t")
        || stem.ends_with("_thumb")
        || Path::new(stem)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("t"))
        || stem.ends_with("-t")
        || stem.ends_with("_thum")
}

fn extract_cache_key_and_mime(output_path: &str) -> Result<(String, &'static str), AppError> {
    let key = Path::new(output_path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            AppError::media_error(
                "解码产物缺少合法缓存文件名。",
                "请重新触发媒体按需解码。",
            )
        })?;
    let mime = mime_for_cache_key(key).ok_or_else(|| {
        AppError::media_error(
            "解码产物扩展名不在允许的安全白名单内。",
            "仅允许 jpg/png/gif/webp/bmp/wav 格式媒体进入浏览器预览。",
        )
    })?;
    Ok((key.to_owned(), mime))
}

fn mime_for_cache_key(cache_key: &str) -> Option<&'static str> {
    let (hash, ext) = cache_key.split_once('.')?;
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    match ext {
        "jpg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "wav" => Some("audio/wav"),
        _ => None,
    }
}

fn normalize_safe_emoji_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn is_valid_year_month_dir_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return false;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit) {
        return false;
    }
    matches!((bytes[5], bytes[6]), (b'0', b'1'..=b'9') | (b'1', b'0'..=b'2'))
}

fn civil_year_month_from_days(days_since_epoch: i64) -> (i64, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    (year, month)
}

fn year_month_from_timestamp(timestamp: i64) -> Option<String> {
    if timestamp < 0 {
        return None;
    }
    let secs = if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp
    };
    let local_secs = secs.saturating_add(8 * 3600);
    let days = local_secs.div_euclid(86_400);
    let (year, month) = civil_year_month_from_days(days);
    (0..=9999)
        .contains(&year)
        .then(|| format!("{year:04}-{month:02}"))
}

fn collect_emoji_cache_month_dirs(canonical_root: &Path, timestamp: Option<i64>) -> Vec<PathBuf> {
    let cache_dir = canonical_root.join("cache");
    let Ok(cache_meta) = fs::symlink_metadata(&cache_dir) else {
        return Vec::new();
    };
    if cache_meta.file_type().is_symlink() {
        return Vec::new();
    }
    let Ok(canonical_cache) = fs::canonicalize(&cache_dir) else {
        return Vec::new();
    };
    if !canonical_cache.starts_with(canonical_root) || !canonical_cache.is_dir() {
        return Vec::new();
    }

    let mut ordered_months: Vec<String> = Vec::new();
    if let Some(ym) = timestamp.and_then(year_month_from_timestamp) {
        ordered_months.push(ym);
    }

    let mut scanned_months: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&canonical_cache) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            if is_valid_year_month_dir_name(&name) {
                scanned_months.push(name);
            }
        }
    }
    scanned_months.sort_unstable_by(|a, b| b.cmp(a));
    for ym in scanned_months.into_iter().take(MAX_EMOJI_CACHE_MONTH_SCAN) {
        if !ordered_months.contains(&ym) {
            ordered_months.push(ym);
        }
    }

    ordered_months
        .into_iter()
        .map(|ym| canonical_cache.join(ym).join("Emoticon"))
        .collect()
}

fn join_rel_subpath(root: &Path, rel_dir: &str) -> PathBuf {
    let mut dir = root.to_path_buf();
    for seg in rel_dir.split('/') {
        dir.push(seg);
    }
    dir
}

fn probe_first_verified_in_dir(
    canonical_root: &Path,
    base_dir: &Path,
    bucket: Option<&str>,
    file_names: &[String],
) -> Option<PathBuf> {
    if !base_dir.is_dir() {
        return None;
    }
    if let Some(b) = bucket {
        let bucket_dir = base_dir.join(b);
        if bucket_dir.is_dir() {
            for name in file_names {
                let candidate = bucket_dir.join(name);
                if let Some(verified) =
                    verify_existing_file_within_root(canonical_root, &candidate)
                {
                    return Some(verified);
                }
            }
        }
    }
    for name in file_names {
        let candidate = base_dir.join(name);
        if let Some(verified) = verify_existing_file_within_root(canonical_root, &candidate) {
            return Some(verified);
        }
    }
    None
}

fn probe_first_verified_across_dirs(
    canonical_root: &Path,
    dirs: &[PathBuf],
    bucket: Option<&str>,
    file_names: &[String],
) -> Option<PathBuf> {
    dirs.iter()
        .find_map(|dir| probe_first_verified_in_dir(canonical_root, dir, bucket, file_names))
}

/// 探测微信 4.x 分桶与兼容 3.x 本地自定义表情原图与缩略图路径：`(original_path, thumb_path)`。
fn probe_local_emoji_candidates(
    source_root: &Path,
    md5: &str,
    timestamp: Option<i64>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let Some(clean_md5) = normalize_safe_emoji_hex(md5) else {
        return (None, None);
    };
    let Ok(canonical_root) = fs::canonicalize(source_root) else {
        return (None, None);
    };
    let bucket = (clean_md5.len() >= 2).then(|| &clean_md5[..2]);
    let cache_month_dirs = collect_emoji_cache_month_dirs(&canonical_root, timestamp);
    let cache_flat_dir = canonical_root.join("cache").join("Emoticon");
    let legacy_dirs: Vec<PathBuf> = EMOJI_LOCAL_SUBDIRS
        .iter()
        .map(|rel| join_rel_subpath(&canonical_root, rel))
        .collect();

    let orig_names = [
        clean_md5.clone(),
        format!("{clean_md5}.gif"),
        format!("{clean_md5}.png"),
        format!("{clean_md5}.jpg"),
        format!("{clean_md5}.webp"),
        format!("{clean_md5}.dat"),
    ];
    let mut orig_dirs = vec![
        canonical_root
            .join("business")
            .join("emoticon")
            .join("Persist"),
        canonical_root.join("emoticon").join("Persist"),
    ];
    orig_dirs.extend(cache_month_dirs.iter().cloned());
    orig_dirs.push(cache_flat_dir.clone());
    orig_dirs.extend(legacy_dirs.iter().cloned());

    let original_path =
        probe_first_verified_across_dirs(&canonical_root, &orig_dirs, bucket, &orig_names);

    let thumb_dir_names = [
        clean_md5.clone(),
        format!("{clean_md5}.thumb"),
        format!("{clean_md5}_thumb"),
        format!("{clean_md5}_t"),
        format!("{clean_md5}_t.dat"),
        format!("{clean_md5}_thumb.dat"),
        format!("{clean_md5}.png"),
        format!("{clean_md5}.jpg"),
        format!("{clean_md5}.gif"),
        format!("{clean_md5}.webp"),
        format!("{clean_md5}.dat"),
    ];
    let thumb_dedicated_dirs = [
        canonical_root
            .join("business")
            .join("emoticon")
            .join("Thumb"),
        canonical_root.join("emoticon").join("Thumb"),
    ];

    let cache_and_legacy_thumb_names = [
        format!("{clean_md5}_t"),
        format!("{clean_md5}.thumb"),
        format!("{clean_md5}_thumb"),
        format!("{clean_md5}_t.dat"),
        format!("{clean_md5}_thumb.dat"),
        format!("{clean_md5}_t.jpg"),
        format!("{clean_md5}_t.png"),
        format!("{clean_md5}_t.gif"),
        format!("{clean_md5}_t.webp"),
    ];
    let mut cache_and_legacy_thumb_dirs = cache_month_dirs;
    cache_and_legacy_thumb_dirs.push(cache_flat_dir);
    cache_and_legacy_thumb_dirs.extend(legacy_dirs);

    let thumb_path = probe_first_verified_across_dirs(
        &canonical_root,
        &thumb_dedicated_dirs,
        bucket,
        &thumb_dir_names,
    )
    .or_else(|| {
        probe_first_verified_across_dirs(
            &canonical_root,
            &cache_and_legacy_thumb_dirs,
            bucket,
            &cache_and_legacy_thumb_names,
        )
    });

    (original_path, thumb_path)
}

fn probe_local_voice_file(
    source_root: &Path,
    local_id: Option<i64>,
    server_id: Option<i64>,
    client_msg_id: Option<&str>,
) -> Option<PathBuf> {
    let canonical_root = fs::canonicalize(source_root).ok()?;
    let mut stems = Vec::new();
    if let Some(cid) = client_msg_id
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        stems.push(cid.to_owned());
    }
    if let Some(svr) = server_id {
        stems.push(svr.to_string());
    }
    if let Some(loc) = local_id {
        stems.push(loc.to_string());
    }

    for rel_dir in VOICE_LOCAL_SUBDIRS {
        let mut dir = canonical_root.clone();
        for seg in rel_dir.split('/') {
            dir.push(seg);
        }
        if !dir.is_dir() {
            continue;
        }
        for stem in &stems {
            for ext in ["silk", "amr", "aud"] {
                let candidate = dir.join(format!("{stem}.{ext}"));
                if let Some(verified) =
                    verify_existing_file_within_root(&canonical_root, &candidate)
                {
                    return Some(verified);
                }
            }
        }
    }
    None
}

pub(crate) fn verify_existing_file_within_root(canonical_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(candidate).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let resolved = fs::canonicalize(candidate).ok()?;
    if !resolved.starts_with(canonical_root) || resolved == canonical_root {
        return None;
    }
    fs::metadata(&resolved)
        .is_ok_and(|m| m.is_file())
        .then_some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::thread;
    use std::time::Duration;

    use chatfolio_core_crypto::test_support::{
        build_plaintext_sqlite_with_reserve, write_synthetic_encrypted_db,
    };
    use chatfolio_core_crypto::{
        CFPATCH_MAGIC, CFPATCH_VERSION, KeyHex, OfflineV2MediaKey, SALT_SIZE,
        SQLCIPHER4_PAGE_SIZE, cfpatch_path_for,
    };
    use sha2::{Digest, Sha256};
    use chatfolio_core_db::synthetic::generate_synthetic_account;
    use chatfolio_core_key::{AccountSourceKind, save_verified_vault};
    use chatfolio_core_media::WXAM_HEADER_PREFIX;
    use tempfile::TempDir;

    use crate::setup::{
        ImportManualKeyInput, RunInitialDecryptInput, import_manual_key_in_workspace,
        run_initial_decrypt_with_paths_and_viewer, switch_active_account_with_paths_and_viewer,
    };

    const SYNTHETIC_HEX_A: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(v) => panic!("{ctx}: expected Err, got Ok({v:?})"),
            Err(err) => err,
        }
    }

    fn test_paths_for(root: &Path) -> ConfigPaths {
        let app_data_dir = root.join("ChatFolio");
        let default_workspace_dir = root.join("workspace");
        ConfigPaths {
            app_data_dir,
            default_workspace_dir,
        }
    }

    fn setup_synthetic_viewer_env() -> (TempDir, ConfigPaths, chatfolio_core_db::synthetic::SyntheticWorkspace) {
        let temp = must_ok(TempDir::new(), "创建临时测试目录");
        let synth = must_ok(generate_synthetic_account(temp.path()), "生成合成账号库");
        let paths = test_paths_for(temp.path());
        let cfg = GlobalConfig {
            schema_version: 1,
            workspace_dir: temp.path().join("workspace").to_string_lossy().into_owned(),
            active_account_id: Some(synth.account_id.clone()),
            update_check_enabled: false,
            proxy_url: None,
            theme: config::ThemePreference::System,
            ffmpeg_path: None,
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "写入合成工作区 config.json",
        );
        (temp, paths, synth)
    }

    fn save_vault_for_synthetic_account(
        workspace_dir: &Path,
        synth: &chatfolio_core_db::synthetic::SyntheticWorkspace,
        v2_media_key: Option<OfflineV2MediaKey>,
    ) {
        let scratch = synth.root_dir.join("_vault_scratch");
        must_ok(fs::create_dir_all(&scratch), "创建加密临时目录");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析主密钥");
        let enc_db = synth.source_account_dir.join("db_storage").join("contact.db");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &enc_db,
                &key,
                [0x33_u8; SALT_SIZE],
                &["CREATE TABLE contact(username TEXT PRIMARY KEY);"],
            ),
            "生成合成加密库供 DPAPI 保险库验真",
        );
        let _ = fs::remove_dir_all(&scratch);

        let mut ks = KeySet::with_master_key(key);
        ks.v2_media_key = v2_media_key;

        let meta = VaultMetadata::new(
            &synth.account_id,
            &synth.wxid,
            AccountSourceKind::OfflineDirectory,
            synth
                .source_account_dir
                .join("db_storage")
                .to_string_lossy()
                .as_ref(),
        )
        .with_xwechat_files_dir(synth.source_account_dir.to_string_lossy().as_ref());

        must_ok(
            save_verified_vault(workspace_dir, &meta, &ks, &[]),
            "保存带离线 V2 密钥的 DPAPI 保险库",
        );
    }

    // 纯 Rust 标准 AES-128 单块加密（仅测试构造合成 V2 .dat 容器用，无外部依赖）
    #[allow(clippy::many_single_char_names)]
    fn aes128_encrypt_block(key: &[u8; 16], input: &[u8; 16]) -> [u8; 16] {
        const SBOX: [u8; 256] = [
            0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
            0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
            0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
            0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
            0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
            0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
            0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
            0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
            0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
            0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
            0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
            0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
            0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
            0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
            0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
            0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
        ];
        const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];
        const fn xtime(x: u8) -> u8 {
            if (x & 0x80) != 0 {
                (x << 1) ^ 0x1b
            } else {
                x << 1
            }
        }

        let mut rk = [0_u8; 176];
        rk[..16].copy_from_slice(key);
        for i in 4..44 {
            let mut temp = [
                rk[(i - 1) * 4],
                rk[(i - 1) * 4 + 1],
                rk[(i - 1) * 4 + 2],
                rk[(i - 1) * 4 + 3],
            ];
            if i % 4 == 0 {
                temp = [
                    SBOX[usize::from(temp[1])] ^ RCON[i / 4 - 1],
                    SBOX[usize::from(temp[2])],
                    SBOX[usize::from(temp[3])],
                    SBOX[usize::from(temp[0])],
                ];
            }
            for b in 0..4 {
                rk[i * 4 + b] = rk[(i - 4) * 4 + b] ^ temp[b];
            }
        }

        let mut s = *input;
        for i in 0..16 {
            s[i] ^= rk[i];
        }
        for round in 1..=10 {
            for b in &mut s {
                *b = SBOX[usize::from(*b)];
            }
            // ShiftRows
            let t = s;
            s[1] = t[5];
            s[5] = t[9];
            s[9] = t[13];
            s[13] = t[1];
            s[2] = t[10];
            s[6] = t[14];
            s[10] = t[2];
            s[14] = t[6];
            s[3] = t[15];
            s[7] = t[3];
            s[11] = t[7];
            s[15] = t[11];

            if round < 10 {
                for col in 0..4 {
                    let i = col * 4;
                    let (a, b, c, d) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                    let e = a ^ b ^ c ^ d;
                    s[i] ^= e ^ xtime(a ^ b);
                    s[i + 1] ^= e ^ xtime(b ^ c);
                    s[i + 2] ^= e ^ xtime(c ^ d);
                    s[i + 3] ^= e ^ xtime(d ^ a);
                }
            }
            for i in 0..16 {
                s[i] ^= rk[round * 16 + i];
            }
        }
        s
    }

    fn build_synthetic_v2_jpeg(aes_key: &[u8; 16], xor_key: u8) -> (Vec<u8>, Vec<u8>) {
        let mut jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        ];
        jpeg.extend_from_slice(&[0x42_u8; 40]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        // 前 16 字节 + PKCS7 整块 0x10 填充（共 32 字节密文），尾部 16 字节 XOR
        let mut b0 = [0_u8; 16];
        b0.copy_from_slice(&jpeg[..16]);
        let b1 = [0x10_u8; 16];
        let c0 = aes128_encrypt_block(aes_key, &b0);
        let c1 = aes128_encrypt_block(aes_key, &b1);

        let mid = &jpeg[16..jpeg.len() - 16];
        let tail = &jpeg[jpeg.len() - 16..];

        let mut v2 = Vec::new();
        v2.extend_from_slice(V2_HEADER_PREFIX);
        v2.extend_from_slice(&16_u32.to_le_bytes());
        v2.extend_from_slice(&16_u32.to_le_bytes());
        v2.push(0x01);
        v2.extend_from_slice(&c0);
        v2.extend_from_slice(&c1);
        v2.extend_from_slice(mid);
        v2.extend(tail.iter().map(|&b| b ^ xor_key));
        (jpeg, v2)
    }

    fn synthetic_png_bytes() -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ]
    }

    fn synthetic_wxam_bytes() -> Vec<u8> {
        let hevc = [
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60,
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC1, 0x73, 0xD1, 0x89,
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAF, 0x12, 0x34, 0x56, 0x78,
        ];
        let mut wxgf = Vec::with_capacity(16 + hevc.len());
        wxgf.extend_from_slice(WXAM_HEADER_PREFIX);
        wxgf.extend_from_slice(&1_u32.to_le_bytes());
        wxgf.extend_from_slice(&16_u32.to_le_bytes());
        wxgf.extend_from_slice(&u32::try_from(hevc.len()).unwrap_or(0).to_le_bytes());
        wxgf.extend_from_slice(&hevc);
        wxgf
    }

    fn synthetic_valid_silk_v3_bytes() -> Vec<u8> {
        // Tencent SILK v3 前导头 + 两个空分包（触发 PLC 有效帧解码）+ -1 结束标记
        let mut out = b"\x02#!SILK_V3".to_vec();
        out.extend_from_slice(&0_i16.to_le_bytes());
        out.extend_from_slice(&0_i16.to_le_bytes());
        out.extend_from_slice(&(-1_i16).to_le_bytes());
        out
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn context_sessions_cross_shard_pagination_and_zero_aes_key_leak() {
        let (_temp, paths, synth) = setup_synthetic_viewer_env();
        let state = ViewerState::default();

        let ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "加载浏览上下文",
        );
        assert_eq!(ctx.account_id, synth.account_id);
        assert_eq!(ctx.wxid, synth.wxid);
        assert_eq!(ctx.message_shard_count, 2);
        assert!(ctx.has_session_db);
        assert!(ctx.has_contact_db);
        assert!(ctx.has_head_image_db);
        assert!(ctx.has_hardlink_db);
        assert!(ctx.has_media_shards);
        assert!(!ctx.has_ffmpeg_configured);
        assert_eq!(ctx.ffmpeg_source, FfmpegSource::None);

        // 会话列表倒序 + 本地关键字搜索
        let all_sessions = must_ok(
            list_viewer_sessions_with_paths(&paths, &state, None),
            "列举全部会话",
        );
        assert_eq!(all_sessions.len(), 2);
        assert_eq!(all_sessions[0].session_id, synth.group_session_id);
        assert!(all_sessions[0].is_group);
        assert_eq!(all_sessions[0].unread_count, 3);
        assert_eq!(
            all_sessions[0].last_message_preview.as_deref(),
            Some("群聊最新消息")
        );
        assert!(!all_sessions[0].has_avatar);
        assert_eq!(all_sessions[1].session_id, synth.direct_session_id);
        assert_eq!(all_sessions[1].unread_count, 0);
        assert!(all_sessions[1].has_avatar);

        let filtered = must_ok(
            list_viewer_sessions_with_paths(&paths, &state, Some("阿丽丝")),
            "关键字过滤会话",
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].session_id, synth.direct_session_id);

        // 群聊跨 message_0.db & message_1.db 倒序稳定分页（共 9 条，每页 4 条）
        let mut cursor = None;
        let mut collected = Vec::new();
        loop {
            let page = must_ok(
                get_session_messages_with_paths(
                    &paths,
                    &state,
                    &GetSessionMessagesInput {
                        session_id: synth.group_session_id.clone(),
                        before: cursor.clone(),
                        limit: 4,
                    },
                ),
                "跨分片分页查询",
            );
            collected.extend(page.messages);
            if !page.has_more {
                break;
            }
            assert!(page.next_cursor.is_some());
            cursor = page.next_cursor;
        }
        assert_eq!(collected.len(), 9);
        assert!(collected.iter().any(|m| m.shard.starts_with("message_0.db::")));
        assert!(collected.iter().any(|m| m.shard.starts_with("message_1.db::")));
        for pair in collected.windows(2) {
            assert!(pair[0].timestamp >= pair[1].timestamp);
        }

        // 验证包含 aes_key 的 Image 原始消息映射到 ViewerMessageDto 后 JSON 绝不泄漏 aes_key
        let rich_with_aes = RichMessageRecord {
            record: chatfolio_core_db::MessageRecord {
                local_id: 99,
                server_id: 9900,
                session_id: synth.direct_session_id.clone(),
                sender_id: synth.wxid.clone(),
                sender_name: "我".to_owned(),
                is_self: true,
                timestamp: 1_764_318_000,
                kind: MessageKind::Image,
                text: "[图片]".to_owned(),
            },
            shard: "message_0.db".to_owned(),
            raw_type: 3,
            full_local_type: 3,
            compress_flag: 0,
            was_zstd_compressed: false,
            content: ParsedContent::Image {
                md5: Some(synth.existing_image_md5.clone()),
                aes_key: Some("SUPER_SECRET_IMAGE_AES_KEY_NEVER_LEAK".to_owned()),
                length: Some(4096),
                thumb_length: Some(512),
                local_file_stem: Some("abcdef0123456789abcdef0123456789".to_owned()),
            },
        };
        let dto = map_rich_message_to_dto(rich_with_aes);
        let serialized = must_ok(serde_json::to_string(&dto), "序列化 ViewerMessageDto");
        assert!(!serialized.contains("aes_key"));
        assert!(!serialized.contains("SUPER_SECRET_IMAGE_AES_KEY_NEVER_LEAK"));
        assert!(serialized.contains(r#""type":"image""#));
        assert!(serialized.contains(r#""local_file_stem":"abcdef0123456789abcdef0123456789""#));

        // 联系人与附件元数据（绝不返回磁盘绝对路径）及头像二进制读取
        let contact = must_ok(
            get_viewer_contact_with_paths(&paths, &state, &synth.direct_session_id),
            "查询联系人",
        );
        assert!(contact.is_some());

        let att = must_ok(
            get_attachment_metadata_with_paths(&paths, &state, &synth.existing_file_md5),
            "查询附件元数据",
        )
        .unwrap_or_else(|| panic!("应命中合成 PDF 附件元数据"));
        assert_eq!(att.file_name, "report.pdf");
        let att_json = must_ok(serde_json::to_string(&att), "序列化 AttachmentMetaDto");
        assert!(!att_json.contains("resolved_path"));

        let avatar = must_ok(
            get_contact_avatar_bytes_with_paths(&paths, &state, &synth.direct_session_id),
            "读取联系人头像字节",
        );
        assert!(avatar.starts_with(b"\x89PNG"));

        let missing_avatar = must_err(
            get_contact_avatar_bytes_with_paths(&paths, &state, "wxid_synthetic_no_avatar"),
            "缺失头像应返回 MEDIA_NOT_FOUND",
        );
        assert_eq!(missing_avatar.code, "MEDIA_NOT_FOUND");

        let missing_session = must_err(
            get_session_messages_with_paths(
                &paths,
                &state,
                &GetSessionMessagesInput {
                    session_id: "wxid_synthetic_nonexistent_chat".to_owned(),
                    before: None,
                    limit: 20,
                },
            ),
            "不存在会话应返回 SESSION_NOT_FOUND",
        );
        assert_eq!(missing_session.code, "SESSION_NOT_FOUND");
    }

    #[test]
    fn inactive_account_missing_db_and_invalid_cache_key_errors() {
        let temp = must_ok(TempDir::new(), "临时目录");
        let paths = test_paths_for(temp.path());
        let state = ViewerState::default();

        // 1. 无激活账号 -> ACCOUNT_NOT_ACTIVE
        let _ = must_ok(config::load_global_config_with_paths(&paths), "初始化默认配置");
        let err_inactive = must_err(
            get_viewer_account_context_with_paths(&paths, &state),
            "未激活账号应报错",
        );
        assert_eq!(err_inactive.code, "ACCOUNT_NOT_ACTIVE");

        // 2. 激活账号但缺失明文库 -> DECRYPTED_DB_MISSING
        let mut cfg = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg.active_account_id = Some("wxid_synthetic_empty".to_owned());
        must_ok(config::save_global_config_with_paths(&paths, cfg), "保存激活账号");
        let err_missing_db = must_err(
            get_viewer_account_context_with_paths(&paths, &state),
            "缺失明文库应报错",
        );
        assert_eq!(err_missing_db.code, "DECRYPTED_DB_MISSING");

        // 3. 非法缓存键拦截 -> INVALID_ARGUMENT
        let (_t2, paths2, _synth2) = setup_synthetic_viewer_env();
        let state2 = ViewerState::default();
        for bad_key in [
            "../secret.jpg",
            "sub/0000000000000000000000000000000000000000000000000000000000000000.jpg",
            "0000000000000000000000000000000000000000000000000000000000000000.exe",
            "not-a-sha256.png",
        ] {
            let err = must_err(
                read_cached_media_bytes_with_paths(&paths2, &state2, bad_key),
                "非法缓存键必须被拦截",
            );
            assert_eq!(err.code, "INVALID_ARGUMENT");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn thumb_original_variants_offline_v2_wxam_fallback_and_silk_cache_dedup() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace_dir = temp.path().join("workspace");

        // 配置真实 DPAPI 保险库含离线 V2 密钥（无本地 kvcomm 目录）
        let aes_key = [
            0x10, 0x22, 0x34, 0x46, 0x58, 0x6A, 0x7C, 0x8E, 0x91, 0xA3, 0xB5, 0xC7, 0xD9, 0xEB,
            0x0D, 0x1F,
        ];
        let xor_key = 0x5A_u8;
        save_vault_for_synthetic_account(
            &workspace_dir,
            &synth,
            Some(OfflineV2MediaKey::from_raw(aes_key, xor_key)),
        );

        let attach_dir = synth
            .source_account_dir
            .join("msg")
            .join("attach")
            .join("2026-11");

        // 1. 写入 V2 原图 + V1 缩略图（同目录下 *_t.dat）
        let (plain_jpg, v2_orig) = build_synthetic_v2_jpeg(&aes_key, xor_key);
        must_ok(
            fs::write(attach_dir.join("synthetic_img.dat"), &v2_orig),
            "写入 V2 原图",
        );
        let plain_thumb = synthetic_png_bytes();
        let v1_thumb: Vec<u8> = plain_thumb.iter().map(|&b| b ^ 0x33).collect();
        must_ok(
            fs::write(attach_dir.join("synthetic_img_t.dat"), &v1_thumb),
            "写入 V1 缩略图",
        );

        let state = ViewerState::default();
        let ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "加载带离线 V2 的上下文",
        );
        assert!(ctx.has_v2_media_key);

        // variant = "thumb" 优先解码缩略图（PNG）
        let thumb_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(synth.existing_image_md5.clone()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "解码缩略图变体",
        );
        assert_eq!(thumb_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(thumb_res.mime_type.as_deref(), Some("image/png"));
        assert!(!thumb_res.cache_hit);
        let thumb_key = thumb_res
            .cache_key
            .clone()
            .unwrap_or_else(|| panic!("缩略图应返回 cache_key"));
        let thumb_bytes = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &thumb_key),
            "读取缩略图缓存字节",
        );
        assert_eq!(thumb_bytes, plain_thumb);

        // variant = "original" 升级解码 V2 原图（通过 vault.dpapi 离线 V2 密钥验真后缓存 JPEG）
        let orig_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(synth.existing_image_md5.clone()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "解码原图 V2 变体",
        );
        assert_eq!(orig_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(orig_res.mime_type.as_deref(), Some("image/jpeg"));
        assert!(!orig_res.cache_hit);
        let orig_key = orig_res
            .cache_key
            .clone()
            .unwrap_or_else(|| panic!("原图应返回 cache_key"));
        let orig_bytes = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &orig_key),
            "读取原图缓存字节",
        );
        assert_eq!(orig_bytes, plain_jpg);

        // 二次请求命中去重缓存
        let orig_res_2 = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(synth.existing_image_md5.clone()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "二次请求命中原图缓存",
        );
        assert!(orig_res_2.cache_hit);
        assert_eq!(orig_res_2.cache_key, orig_res.cache_key);

        // 2. 将原图替换为 WxAM（未配置 ffmpeg_path）-> 诚实降级为 FallbackThumbnail 并送达缩略图
        must_ok(
            fs::write(attach_dir.join("synthetic_img.dat"), synthetic_wxam_bytes()),
            "写入 WxAM 原图",
        );
        let wxam_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(synth.existing_image_md5.clone()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "WxAM 无 ffmpeg 诚实降级",
        );
        assert_eq!(wxam_res.status, ResolvedMediaStatus::FallbackThumbnail);
        assert_eq!(wxam_res.cache_key.as_deref(), Some(thumb_key.as_str()));
        assert_eq!(wxam_res.mime_type.as_deref(), Some("image/png"));
        assert!(
            wxam_res
                .fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("ffmpeg"))
        );

        // 3. 本地缺失 Emoji -> NotFound（不联网）
        let missing_emoji = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some("eeee4444eeee4444eeee4444eeee4444".to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Emoji,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "本地缺失 Emoji 应安全返回 NotFound",
        );
        assert_eq!(missing_emoji.status, ResolvedMediaStatus::NotFound);
        assert!(missing_emoji.cache_key.is_none());

        // 4. 语音回退本地 SILK v3 文件 -> 24kHz WAV 缓存去重（先使用本地文件回退路径测试真转码）
        let voice_dir = synth.source_account_dir.join("msg").join("voice");
        must_ok(fs::create_dir_all(&voice_dir), "创建合成语音目录");
        must_ok(
            fs::write(
                voice_dir.join("voice_local_clip.silk"),
                synthetic_valid_silk_v3_bytes(),
            ),
            "写入合成 SILK v3 语音文件",
        );

        let voice_1 = must_ok(
            resolve_viewer_voice_with_paths(
                &paths,
                &state,
                &ResolveViewerVoiceInput {
                    session_id: synth.direct_session_id.clone(),
                    local_id: 999,
                    server_id: 999_999,
                    client_msg_id: Some("voice_local_clip".to_owned()),
                },
            ),
            "首次 SILK 转 WAV",
        );
        assert_eq!(voice_1.status, ResolvedMediaStatus::Decoded);
        assert_eq!(voice_1.mime_type.as_deref(), Some("audio/wav"));
        assert!(!voice_1.cache_hit);
        let wav_key = voice_1
            .cache_key
            .clone()
            .unwrap_or_else(|| panic!("应产出 WAV cache_key"));
        let wav_bytes = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &wav_key),
            "读取缓存 WAV 字节",
        );
        assert!(wav_bytes.starts_with(b"RIFF"));
        assert_eq!(&wav_bytes[8..12], b"WAVE");

        let voice_2 = must_ok(
            resolve_viewer_voice_with_paths(
                &paths,
                &state,
                &ResolveViewerVoiceInput {
                    session_id: synth.direct_session_id.clone(),
                    local_id: 999,
                    server_id: 999_999,
                    client_msg_id: Some("voice_local_clip".to_owned()),
                },
            ),
            "二次请求命中 WAV 缓存去重",
        );
        assert!(voice_2.cache_hit);
        assert_eq!(voice_2.cache_key, voice_1.cache_key);

        // 验证 media_0.db 条件下推命中 BLOB（合成库中的 6B 截断 SILK 会进入解码器返回 MEDIA_ERROR 而非 NotFound）
        let media_db_err = must_err(
            resolve_viewer_voice_with_paths(
                &paths,
                &state,
                &ResolveViewerVoiceInput {
                    session_id: synth.direct_session_id.clone(),
                    local_id: synth.voice_local_id,
                    server_id: synth.voice_server_id,
                    client_msg_id: None,
                },
            ),
            "media_0.db 合成截断 SILK 应命中解码器返回 MEDIA_ERROR",
        );
        assert_eq!(media_db_err.code, "MEDIA_ERROR");

        // 缺失语音 -> NotFound
        let missing_voice = must_ok(
            resolve_viewer_voice_with_paths(
                &paths,
                &state,
                &ResolveViewerVoiceInput {
                    session_id: synth.direct_session_id,
                    local_id: 888,
                    server_id: 888_888,
                    client_msg_id: None,
                },
            ),
            "缺失语音应返回 NotFound",
        );
        assert_eq!(missing_voice.status, ResolvedMediaStatus::NotFound);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn all_sixteen_viewer_message_content_variants_match_frontend_type_tags() {
        let dummy_card = |category: ViewerInfoCardCategory| ViewerInfoCardDto {
            category,
            title: "标题".to_owned(),
            subtitle: Some("副标题".to_owned()),
            details: vec![("字段".to_owned(), "值".to_owned())],
        };

        let samples: [(&str, ViewerMessageContentDto); 16] = [
            ("text", ViewerMessageContentDto::Text { text: "hi".to_owned() }),
            (
                "image",
                ViewerMessageContentDto::Image {
                    md5: Some("11111111111111111111111111111111".to_owned()),
                    local_file_stem: Some("22222222222222222222222222222222".to_owned()),
                    length: Some(128),
                    thumb_length: Some(32),
                },
            ),
            (
                "voice",
                ViewerMessageContentDto::Voice {
                    length_ms: Some(2500),
                    voice_format: Some(4),
                    client_msg_id: Some("c1".to_owned()),
                    transcript: Some("合成语音转写".to_owned()),
                },
            ),
            (
                "video",
                ViewerMessageContentDto::Video {
                    md5: None,
                    length: Some(1024),
                    play_length_sec: Some(5),
                    thumb_length: Some(64),
                },
            ),
            (
                "file",
                ViewerMessageContentDto::File {
                    file_name: "a.pdf".to_owned(),
                    size_bytes: Some(99),
                    ext: Some("pdf".to_owned()),
                    md5: None,
                },
            ),
            (
                "link",
                ViewerMessageContentDto::Link {
                    title: "doc".to_owned(),
                    description: None,
                    url: Some("https://example.invalid".to_owned()),
                    source_name: None,
                    card: dummy_card(ViewerInfoCardCategory::Link),
                },
            ),
            (
                "quote",
                ViewerMessageContentDto::Quote {
                    text: "ok".to_owned(),
                    quoted_sender: Some("Alice".to_owned()),
                    quoted_content: "ping".to_owned(),
                    quoted_server_id: Some(1),
                    quoted_type: Some(1),
                },
            ),
            (
                "merged_forward",
                ViewerMessageContentDto::MergedForward {
                    title: "转发".to_owned(),
                    items: vec![],
                    truncated_by_depth: false,
                },
            ),
            ("system", ViewerMessageContentDto::System { text: "sys".to_owned() }),
            (
                "emoji",
                ViewerMessageContentDto::Emoji {
                    md5: None,
                    product_id: None,
                    local_cache_key: None,
                    width: Some(120),
                    height: Some(120),
                    caption: None,
                    card: dummy_card(ViewerInfoCardCategory::Emoji),
                },
            ),
            (
                "red_packet",
                ViewerMessageContentDto::RedPacket {
                    card: dummy_card(ViewerInfoCardCategory::RedPacket),
                },
            ),
            (
                "transfer",
                ViewerMessageContentDto::Transfer {
                    card: dummy_card(ViewerInfoCardCategory::Transfer),
                },
            ),
            (
                "call",
                ViewerMessageContentDto::Call {
                    card: dummy_card(ViewerInfoCardCategory::Call),
                },
            ),
            (
                "location",
                ViewerMessageContentDto::Location {
                    card: dummy_card(ViewerInfoCardCategory::Location),
                },
            ),
            (
                "mini_program",
                ViewerMessageContentDto::MiniProgram {
                    card: dummy_card(ViewerInfoCardCategory::MiniProgram),
                },
            ),
            (
                "unknown",
                ViewerMessageContentDto::Unknown {
                    raw_type: 9999,
                    summary: "raw".to_owned(),
                },
            ),
        ];

        for (expected_tag, variant) in samples {
            let val = must_ok(serde_json::to_value(&variant), "序列化消息内容变体");
            assert_eq!(
                val.get("type").and_then(serde_json::Value::as_str),
                Some(expected_tag)
            );
            assert!(val.get("aes_key").is_none());
        }
    }

    #[test]
    fn decode_concurrency_guard_enforces_bounded_permits() {
        let limiter = DecodeConcurrencyLimiter::new(2);
        assert_eq!(limiter.max_permits(), 2);

        let current = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(6));
        let mut handles = Vec::new();

        for _ in 0..6 {
            let lim = limiter.clone();
            let cur = Arc::clone(&current);
            let pk = Arc::clone(&peak);
            let bar = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                bar.wait();
                let _permit = lim.acquire();
                let now = cur.fetch_add(1, Ordering::SeqCst) + 1;
                pk.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(20));
                cur.fetch_sub(1, Ordering::SeqCst);
            }));
        }

        for h in handles {
            must_ok(h.join(), "等待并发解码线程结束");
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(limiter.active_count(), 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn write_guard_drains_readers_blocks_concurrent_browse_and_allows_windows_redecrypt() {
        let temp = must_ok(TempDir::new(), "创建重跑解密并发测试目录");
        let paths = test_paths_for(temp.path());
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "初始化默认配置");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let account_id = "wxid_synthetic_locktest";
        let source_account_dir = temp.path().join("offline_src").join(account_id);
        let db_storage = source_account_dir.join("db_storage");
        let contact_dir = db_storage.join("contact");
        must_ok(fs::create_dir_all(&contact_dir), "创建源 db_storage/contact");

        let scratch = temp.path().join("_enc_scratch");
        must_ok(fs::create_dir_all(&scratch), "创建加密临时目录");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析主密钥");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &contact_dir.join("contact.db"),
                &key,
                [0x45_u8; SALT_SIZE],
                &[
                    "CREATE TABLE contact(username TEXT PRIMARY KEY, alias TEXT, nick_name TEXT, remark TEXT, head_img_md5 TEXT);
                     INSERT INTO contact VALUES ('wxid_synthetic_friend', '', 'FriendV1', '', '');",
                ],
            ),
            "写入合成加密 contact.db",
        );
        let _ = fs::remove_dir_all(&scratch);

        // 1. 手动导入密钥并执行首次解密
        must_ok(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: account_id.to_owned(),
                    wxid: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    source_account_dir: Some(source_account_dir.to_string_lossy().into_owned()),
                    is_offline: true,
                    input_mode: "master_hex".to_owned(),
                    secret_payload: SYNTHETIC_HEX_A.to_owned(),
                    key_mode: "passphrase".to_owned(),
                    offline_v2_key_hex: None,
                    offline_v2_xor_hex: None,
                    offline_emoticon_key_hex: None,
                },
            ),
            "导入密钥",
        );

        let state = ViewerState::default();
        let first_decrypt = must_ok(
            run_initial_decrypt_with_paths_and_viewer(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &state,
            ),
            "首次解密",
        );
        assert_eq!(first_decrypt.decrypted, 1);

        // 2. 浏览打开只读连接并缓存 ViewerSession（真实持有 Windows SQLite 文件句柄）
        let contact_v1 = must_ok(
            get_viewer_contact_with_paths(&paths, &state, "wxid_synthetic_friend"),
            "首次浏览读取联系人",
        )
        .unwrap_or_else(|| panic!("应读取到 FriendV1"));
        assert_eq!(contact_v1.nick_name.as_deref(), Some("FriendV1"));
        assert!(state.has_cached_session());

        // 3. 验证在途读排空 + 解密写守卫持有期间拒绝并发浏览与重入解密
        let reader_guard = must_ok(state.acquire_read_guard(account_id), "模拟在途只读请求");
        assert_eq!(state.active_reader_count(account_id), 1);

        let state_for_writer = state.clone();
        let writer_ready = Arc::new(Barrier::new(2));
        let writer_acquired = Arc::new(AtomicUsize::new(0));
        let bar_w = Arc::clone(&writer_ready);
        let acq_w = Arc::clone(&writer_acquired);

        let writer_thread = thread::spawn(move || {
            bar_w.wait();
            let write_guard = must_ok(
                state_for_writer.acquire_write_guard(account_id),
                "写守卫应等待在途读归零后成功获取",
            );
            acq_w.store(1, Ordering::SeqCst);

            // 写守卫持有期间：并发浏览与重入解密必须立即返回 ACCOUNT_BUSY
            let browse_err = must_err(
                state_for_writer.acquire_read_guard(account_id),
                "解密期并发浏览应返回 ACCOUNT_BUSY",
            );
            assert_eq!(browse_err.code, "ACCOUNT_BUSY");
            let reenter_err = must_err(
                state_for_writer.acquire_write_guard(account_id),
                "解密期重入解密应返回 ACCOUNT_BUSY",
            );
            assert_eq!(reenter_err.code, "ACCOUNT_BUSY");
            assert!(!state_for_writer.has_cached_session());

            drop(write_guard);
        });

        writer_ready.wait();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            writer_acquired.load(Ordering::SeqCst),
            0,
            "在途只读请求尚未释放前，写守卫不得提前放行"
        );
        // 释放只读守卫，唤醒写守卫
        drop(reader_guard);
        must_ok(writer_thread.join(), "等待写守卫测试线程完成");
        assert_eq!(writer_acquired.load(Ordering::SeqCst), 1);
        assert!(!state.is_account_busy(account_id));

        // 4. 重新打开只读会话持有文件句柄，随后立即强制全量重跑解密替换明文库（验证 Windows 无文件锁冲突）
        let _ = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "重跑解密前重新持有只读连接",
        );
        assert!(state.has_cached_session());

        let second_decrypt = must_ok(
            run_initial_decrypt_with_paths_and_viewer(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: true,
                },
                &state,
            ),
            "浏览持有只读句柄后立即强制重跑解密不应出现 Windows 文件锁冲突",
        );
        assert_eq!(second_decrypt.decrypted, 1);
        assert!(!state.has_cached_session());

        // 5. 验证 switch_active_account 与 save_global_config 配置变更均可失效旧会话
        let _ = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "重新建立会话",
        );
        assert!(state.has_cached_session());

        let mut updated_cfg = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        updated_cfg.ffmpeg_path = Some(
            temp.path()
                .join("bin")
                .join("ffmpeg.exe")
                .to_string_lossy()
                .into_owned(),
        );
        let _ = must_ok(
            save_global_config_with_paths_and_viewer(&paths, updated_cfg, &state),
            "变更 ffmpeg_path 应失效旧会话",
        );
        assert!(!state.has_cached_session());

        let _ = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "再次建立会话",
        );
        assert!(state.has_cached_session());
        let _ = must_ok(
            switch_active_account_with_paths_and_viewer(&paths, "wxid_synthetic_other", &state),
            "切换激活账号应失效旧会话",
        );
        assert!(!state.has_cached_session());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn wechat4_packed_stem_only_resolves_thumb_and_validates_image_inputs() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace_dir = temp.path().join("workspace");
        save_vault_for_synthetic_account(&workspace_dir, &synth, None);

        let state = ViewerState::default();
        let page = must_ok(
            get_session_messages_with_paths(
                &paths,
                &state,
                &GetSessionMessagesInput {
                    session_id: synth.direct_session_id.clone(),
                    before: None,
                    limit: 5,
                },
            ),
            "读取单聊消息以获取分片会话 MD5",
        );
        let sess_md5 = page
            .messages
            .first()
            .and_then(|m| {
                m.shard
                    .split_once("::Msg_")
                    .or_else(|| m.shard.split_once("::msg_"))
            })
            .map_or_else(
                || panic!("应能从 shard 提取会话 MD5"),
                |(_, hash)| hash.to_ascii_lowercase(),
            );

        let stem = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let img_dir = synth
            .source_account_dir
            .join("msg")
            .join("attach")
            .join(&sess_md5)
            .join("2025-11")
            .join("Img");
        must_ok(fs::create_dir_all(&img_dir), "创建微信 4.x Img 目录");

        let plain_png = synthetic_png_bytes();
        let v1_thumb: Vec<u8> = plain_png.iter().map(|&b| b ^ 0x33).collect();
        must_ok(
            fs::write(img_dir.join(format!("{stem}_t.dat")), &v1_thumb),
            "写入仅凭 local_file_stem 定位的缩略图",
        );

        // 仅提供 local_file_stem（md5 为 None 或空串）应成功解析缩略图并读回明文字节
        let res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some("   ".to_owned()),
                    local_file_stem: Some(stem.to_owned()),
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: Some(1_764_316_850),
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "仅凭 local_file_stem 解析微信 4.x 缩略图",
        );
        assert_eq!(res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(res.mime_type.as_deref(), Some("image/png"));
        let cache_key = res
            .cache_key
            .as_deref()
            .unwrap_or_else(|| panic!("应返回缩略图 cache_key"));
        let cached_bytes = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, cache_key),
            "读取已缓存缩略图字节",
        );
        assert_eq!(cached_bytes, plain_png);

        // 两者同为空 -> INVALID_ARGUMENT
        let empty_err = must_err(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(String::new()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "md5 与 local_file_stem 同时为空应报错",
        );
        assert_eq!(empty_err.code, "INVALID_ARGUMENT");

        // 非法十六进制字符 -> INVALID_ARGUMENT
        let bad_stem_err = must_err(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: None,
                    local_file_stem: Some("../evil_stem".to_owned()),
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id,
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "非法 local_file_stem 应被拒绝",
        );
        assert_eq!(bad_stem_err.code, "INVALID_ARGUMENT");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn wechat4_hardlink_h_dat_and_sibling_thumb_resolve_tiered_variants() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace_dir = temp.path().join("workspace");
        save_vault_for_synthetic_account(&workspace_dir, &synth, None);

        let target_md5 = "99998888777766665555444433332222";
        let dir1_hash = "aaaa1111bbbb2222cccc3333dddd4444";
        let dir2_month = "2026-11";
        let file_stem = "feedface0123456789abcdef01234567";

        let img_dir = synth
            .source_account_dir
            .join("msg")
            .join("attach")
            .join(dir1_hash)
            .join(dir2_month)
            .join("Img");
        must_ok(fs::create_dir_all(&img_dir), "创建微信 4.x hardlink Img 目录");

        let plain_thumb = synthetic_png_bytes();
        let v1_thumb: Vec<u8> = plain_thumb.iter().map(|&b| b ^ 0x33).collect();
        must_ok(
            fs::write(img_dir.join(format!("{file_stem}_t.dat")), &v1_thumb),
            "写入兄弟 _t.dat 缩略图",
        );

        let mut plain_jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        ];
        plain_jpeg.extend_from_slice(&[0x55_u8; 24]);
        plain_jpeg.extend_from_slice(&[0xFF, 0xD9]);
        let v1_orig: Vec<u8> = plain_jpeg.iter().map(|&b| b ^ 0x5A).collect();
        must_ok(
            fs::write(img_dir.join(format!("{file_stem}_h.dat")), &v1_orig),
            "写入原图 _h.dat",
        );

        // 重建微信 4.x 风格 hardlink.db（dir1=会话哈希、dir2=YYYY-MM、file_name=<stem>_h.dat）
        let scratch = temp.path().join("_hardlink_scratch");
        must_ok(fs::create_dir_all(&scratch), "创建 hardlink 构造临时目录");
        let insert_sql = format!(
            "CREATE TABLE dir2id (id INTEGER PRIMARY KEY, username TEXT NOT NULL);
             CREATE TABLE image_hardlink_info_v4 (md5 TEXT, file_name TEXT, file_size INTEGER, dir1 INTEGER, dir2 INTEGER);
             INSERT INTO dir2id VALUES (10, '{dir1_hash}');
             INSERT INTO dir2id VALUES (20, '{dir2_month}');
             INSERT INTO image_hardlink_info_v4 VALUES ('{target_md5}', '{file_stem}_h.dat', {}, 10, 20);",
            v1_orig.len()
        );
        let hardlink_bytes = must_ok(
            build_plaintext_sqlite_with_reserve(&scratch, "hardlink.db", &[&insert_sql]),
            "构建微信 4.x hardlink.db",
        );
        must_ok(
            fs::write(synth.decrypted_db_dir.join("hardlink.db"), &hardlink_bytes),
            "覆盖写入合成 hardlink.db",
        );

        let state = ViewerState::default();

        // variant = "thumb" 命中兄弟 _t.dat（PNG）
        let thumb_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(target_md5.to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Thumb,
                },
            ),
            "hardlink 兄弟 _t.dat 缩略图解析",
        );
        assert_eq!(thumb_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(thumb_res.mime_type.as_deref(), Some("image/png"));
        let thumb_bytes = must_ok(
            read_cached_media_bytes_with_paths(
                &paths,
                &state,
                thumb_res.cache_key.as_deref().unwrap_or_default(),
            ),
            "读取兄弟缩略图缓存",
        );
        assert_eq!(thumb_bytes, plain_thumb);

        // variant = "original" 命中 _h.dat 原图（JPEG）
        let orig_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(target_md5.to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id,
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "hardlink _h.dat 原图解析",
        );
        assert_eq!(orig_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(orig_res.mime_type.as_deref(), Some("image/jpeg"));
        let orig_bytes = must_ok(
            read_cached_media_bytes_with_paths(
                &paths,
                &state,
                orig_res.cache_key.as_deref().unwrap_or_default(),
            ),
            "读取原图缓存",
        );
        assert_eq!(orig_bytes, plain_jpeg);
    }

    #[test]
    fn quote_mapping_sanitizes_residual_xml_and_aeskey_at_host_boundary() {
        let make_quote = |text: &str, quoted_content: &str, quoted_type: Option<i32>, record_text: &str| {
            RichMessageRecord {
                record: chatfolio_core_db::MessageRecord {
                    local_id: 201,
                    server_id: 900_201,
                    session_id: "wxid_synthetic_alice".to_owned(),
                    sender_id: "wxid_synthetic_self".to_owned(),
                    sender_name: "我".to_owned(),
                    is_self: true,
                    timestamp: 1_764_319_000,
                    kind: MessageKind::Quote,
                    text: record_text.to_owned(),
                },
                shard: "message_0.db".to_owned(),
                raw_type: 49,
                full_local_type: 49,
                compress_flag: 0,
                was_zstd_compressed: false,
                content: ParsedContent::Quote {
                    text: text.to_owned(),
                    quoted_sender: Some("Alice".to_owned()),
                    quoted_content: quoted_content.to_owned(),
                    quoted_server_id: Some(700_002),
                    quoted_type,
                },
            }
        };

        // 1. 残留图片 XML 与 aeskey/cdnthumbaeskey 时在宿主边界降级为安全摘要
        let raw_img_xml = r#"<?xml version="1.0"?><msg><img aeskey="SECRET_IMG_KEY" cdnthumbaeskey="SECRET_THUMB_KEY" md5="1111" /></msg>"#;
        let img_quote_dto = map_rich_message_to_dto(make_quote(
            "看看这张图",
            raw_img_xml,
            Some(3),
            &format!("看看这张图 (引用 Alice: {raw_img_xml})"),
        ));
        let img_json = must_ok(serde_json::to_string(&img_quote_dto), "序列化图片引用 DTO");
        assert!(!img_json.to_ascii_lowercase().contains("aeskey"));
        assert!(!img_json.to_ascii_lowercase().contains("cdnthumbaeskey"));
        assert!(!img_json.contains("<?xml"));
        assert!(!img_json.contains("<msg"));
        assert_eq!(img_quote_dto.text, "看看这张图 (引用 Alice: [图片])");
        assert_eq!(
            img_quote_dto.content,
            ViewerMessageContentDto::Quote {
                text: "看看这张图".to_owned(),
                quoted_sender: Some("Alice".to_owned()),
                quoted_content: "[图片]".to_owned(),
                quoted_server_id: Some(700_002),
                quoted_type: Some(3),
            }
        );

        // 2. 残留链接 AppMsg XML 时同样降级
        let raw_link_xml = r"<msg><appmsg><type>5</type><title>内部链接</title><aeskey>SECRET_LINK_KEY</aeskey></appmsg></msg>";
        let link_quote_dto = map_rich_message_to_dto(make_quote(
            "已读",
            raw_link_xml,
            Some(49),
            "已读",
        ));
        let link_json = must_ok(serde_json::to_string(&link_quote_dto), "序列化链接引用 DTO");
        assert!(!link_json.to_ascii_lowercase().contains("aeskey"));
        assert!(!link_json.contains("<msg"));
        assert!(!link_json.contains("<appmsg"));
        assert_eq!(
            link_quote_dto.content,
            ViewerMessageContentDto::Quote {
                text: "已读".to_owned(),
                quoted_sender: Some("Alice".to_owned()),
                quoted_content: "[引用消息]".to_owned(),
                quoted_server_id: Some(700_002),
                quoted_type: Some(49),
            }
        );

        // 3. 普通纯文本引用完整保留
        let plain_quote_dto = map_rich_message_to_dto(make_quote(
            "好的收到",
            "明天十点评审",
            Some(1),
            "好的收到 (引用 Alice: 明天十点评审)",
        ));
        assert_eq!(plain_quote_dto.text, "好的收到 (引用 Alice: 明天十点评审)");
        assert_eq!(
            plain_quote_dto.content,
            ViewerMessageContentDto::Quote {
                text: "好的收到".to_owned(),
                quoted_sender: Some("Alice".to_owned()),
                quoted_content: "明天十点评审".to_owned(),
                quoted_server_id: Some(700_002),
                quoted_type: Some(1),
            }
        );
    }

    #[test]
    fn resolve_source_account_dir_prefers_db_storage_parent_over_xwechat_root() {
        let temp = must_ok(TempDir::new(), "创建 vault 路径解析测试目录");
        let xwechat_root = temp.path().join("xwechat_files");
        let account_id = "wxid_synthetic_user_9a1b";
        let account_dir = xwechat_root.join(account_id);
        let db_storage_dir = account_dir.join("db_storage");
        must_ok(fs::create_dir_all(&db_storage_dir), "创建账号 db_storage");
        must_ok(fs::create_dir_all(account_dir.join("msg")), "创建账号 msg");

        // 1. xwechat_files_dir 指向顶层父目录，db_storage_dir 指向 <parent>/<account_id>/db_storage
        let meta = VaultMetadata::new(
            account_id,
            "wxid_synthetic_user",
            AccountSourceKind::OfflineDirectory,
            db_storage_dir.to_string_lossy().as_ref(),
        )
        .with_xwechat_files_dir(xwechat_root.to_string_lossy().as_ref());
        assert_eq!(
            resolve_source_account_dir_from_vault(&meta, account_id),
            Some(account_dir.clone()),
            "应优先由 db_storage_dir 返回精确账号目录而非顶层 xwechat_files 父目录"
        );

        // 2. 非 xwechat_files 命名的父目录场景，同样优先返回 <parent>/<account_id>
        let custom_parent = temp.path().join("backup_parent");
        let custom_account = custom_parent.join("wxid_synthetic_alt_0002");
        let custom_db_storage = custom_account.join("db_storage");
        must_ok(fs::create_dir_all(&custom_db_storage), "创建自定义备份账号 db_storage");
        let meta_custom = VaultMetadata::new(
            "wxid_synthetic_alt_0002",
            "wxid_synthetic_alt",
            AccountSourceKind::OfflineDirectory,
            custom_db_storage.to_string_lossy().as_ref(),
        )
        .with_xwechat_files_dir(custom_parent.to_string_lossy().as_ref());
        assert_eq!(
            resolve_source_account_dir_from_vault(&meta_custom, "wxid_synthetic_alt_0002"),
            Some(custom_account)
        );

        // 3. db_storage_dir 不可用时，回退检查 xwechat_files_dir 下的 <account_id> 子目录
        let meta_fallback = VaultMetadata::new(
            account_id,
            "wxid_synthetic_user",
            AccountSourceKind::OfflineDirectory,
            temp.path()
                .join("missing_dir")
                .join("db_storage")
                .to_string_lossy()
                .as_ref(),
        )
        .with_xwechat_files_dir(xwechat_root.to_string_lossy().as_ref());
        assert_eq!(
            resolve_source_account_dir_from_vault(&meta_fallback, account_id),
            Some(account_dir)
        );
    }

    #[test]
    fn kvcomm_system_xwechat_discovery_and_offline_test_isolation() {
        // 1. 隔离单测默认不读取宿主 %APPDATA%\Tencent\xwechat
        let (_temp, paths, _synth) = setup_synthetic_viewer_env();
        let isolated_state = ViewerState::default();
        let isolated_ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &isolated_state),
            "离线隔离上下文加载",
        );
        assert!(
            !isolated_ctx.has_v2_media_key,
            "无离线 V2 密钥且无本地 kvcomm 的隔离单测绝不应被宿主系统 APPDATA 污染"
        );

        // 2. 验证系统环境变量拼接与 net/kvcomm、net_1/kvcomm 探测逻辑
        let fake_env = must_ok(TempDir::new(), "创建模拟系统 xwechat 目录");
        let fake_appdata = fake_env.path().join("Roaming");
        let fake_local = fake_env.path().join("Local");
        let roots = collect_system_xwechat_roots_from_envs(
            Some(fake_appdata.as_os_str()),
            Some(fake_local.as_os_str()),
        );
        assert_eq!(
            roots,
            vec![
                fake_appdata.join("Tencent").join("xwechat"),
                fake_local.join("Tencent").join("xwechat"),
            ]
        );
        assert_eq!(find_candidate_kvcomm_dir_with_roots(None, &roots), None);

        // 在模拟 %APPDATA%\Tencent\xwechat\net_1\kvcomm 放入合成 key_*.statistic
        let net1_kvcomm = fake_appdata
            .join("Tencent")
            .join("xwechat")
            .join("net_1")
            .join("kvcomm");
        must_ok(fs::create_dir_all(&net1_kvcomm), "创建模拟 net_1/kvcomm");
        must_ok(
            fs::write(net1_kvcomm.join("key_123456_0.statistic"), b"synthetic"),
            "写入合成 statistic 文件",
        );

        let expected_xwechat_root = fake_appdata.join("Tencent").join("xwechat");
        assert_eq!(
            find_candidate_kvcomm_dir_with_roots(None, &roots),
            Some(expected_xwechat_root.clone())
        );

        // 3. 显式注入隔离系统目录后，ViewerState 能够探测到 has_v2_media_key == true
        let system_enabled_state = ViewerState::with_system_kvcomm_roots(roots);
        let ctx_with_kvcomm = must_ok(
            get_viewer_account_context_with_paths(&paths, &system_enabled_state),
            "带模拟系统 xwechat 目录加载上下文",
        );
        assert!(ctx_with_kvcomm.has_v2_media_key);
    }

    fn aes128_cbc_encrypt_pkcs7(key: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let pad_len = 16 - (plain.len() % 16);
        let pad_byte = u8::try_from(pad_len).unwrap_or(16);
        let mut padded = Vec::with_capacity(plain.len() + pad_len);
        padded.extend_from_slice(plain);
        padded.resize(plain.len() + pad_len, pad_byte);

        let mut prev = *key;
        let mut out = Vec::with_capacity(padded.len());
        let (chunks, _) = padded.as_chunks::<16>();
        for chunk in chunks {
            let mut block = [0_u8; 16];
            for (dst, (&p, &iv)) in block.iter_mut().zip(chunk.iter().zip(prev.iter())) {
                *dst = p ^ iv;
            }
            let cipher = aes128_encrypt_block(key, &block);
            out.extend_from_slice(&cipher);
            prev = cipher;
        }
        out
    }

    #[allow(clippy::many_single_char_names, clippy::unreadable_literal)]
    fn test_md5_digest(input: &[u8]) -> [u8; 16] {
        const SHIFTS: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
            0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
            0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
            0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
            0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
            0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
            0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
            0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
            0xeb86d391,
        ];

        let bit_len = u64::try_from(input.len()).unwrap_or(0).saturating_mul(8);
        let mut msg = input.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_le_bytes());

        let (mut a0, mut b0, mut c0, mut d0) =
            (0x6745_2301_u32, 0xefcd_ab89_u32, 0x98ba_dcfe_u32, 0x1032_5476_u32);

        let (chunks, _) = msg.as_chunks::<64>();
        for chunk in chunks {
            let mut m = [0_u32; 16];
            let (words, _) = chunk.as_chunks::<4>();
            for (idx, word) in words.iter().enumerate() {
                m[idx] = u32::from_le_bytes(*word);
            }
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for i in 0..64 {
                let (f, g) = match i {
                    0..=15 => ((b & c) | ((!b) & d), i),
                    16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * i) % 16),
                };
                let temp = d;
                d = c;
                c = b;
                let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
                b = b.wrapping_add(sum.rotate_left(SHIFTS[i]));
                a = temp;
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }

        let mut out = [0_u8; 16];
        out[0..4].copy_from_slice(&a0.to_le_bytes());
        out[4..8].copy_from_slice(&b0.to_le_bytes());
        out[8..12].copy_from_slice(&c0.to_le_bytes());
        out[12..16].copy_from_slice(&d0.to_le_bytes());
        out
    }

    fn derive_synthetic_emoticon_keys(code: u64, wxid: &str) -> ([u8; 16], [u8; 16]) {
        use core::fmt::Write as _;

        let digest = test_md5_digest(format!("{code}{wxid}EMOTICON").as_bytes());
        let mut hex = String::with_capacity(32);
        for b in digest {
            let _ = write!(hex, "{b:02x}");
        }
        let mut ascii_hex_key = [0_u8; 16];
        ascii_hex_key.copy_from_slice(&hex.as_bytes()[..16]);
        (digest, ascii_hex_key)
    }

    fn synthetic_gif_bytes() -> Vec<u8> {
        vec![
            b'G', b'I', b'F', b'8', b'9', b'a', 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xFF,
            0xFF, 0xFF, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
            0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
        ]
    }

    fn resolve_emoji_for_test(
        paths: &ConfigPaths,
        state: &ViewerState,
        session_id: &str,
        md5: &str,
        timestamp: Option<i64>,
        variant: ViewerImageVariant,
        ctx: &str,
    ) -> ResolvedMediaDto {
        must_ok(
            resolve_viewer_image_with_paths(
                paths,
                state,
                &ResolveViewerImageInput {
                    md5: Some(md5.to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp,
                    session_id: session_id.to_owned(),
                    kind: ViewerImageKind::Emoji,
                    variant,
                },
            ),
            ctx,
        )
    }

    #[test]
    fn emoji_4x_business_persist_cbc_kvcomm_decrypt_and_session_cache() {
        assert_eq!(
            test_md5_digest(b"abc"),
            [
                0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1,
                0x7f, 0x72,
            ]
        );

        let (temp, paths, synth) = setup_synthetic_viewer_env();
        save_vault_for_synthetic_account(&temp.path().join("workspace"), &synth, None);
        let state = ViewerState::default();

        // 1. 打开会话时不强求预验证表情密钥
        let ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "加载浏览上下文",
        );
        assert_ne!(ctx.wxid, "");
        {
            let guard = state.lock_inner();
            let session = must_ok(
                guard.session.as_ref().ok_or("missing session"),
                "获取活跃会话",
            );
            assert!(session.verified_emoticon_key.is_none());
        }

        // 2. 构造 kvcomm 统计文件与微信 4.x business/emoticon/Persist/<2hex>/<md5>（原始 16B 密钥 CBC 加密 GIF）
        let code: u64 = 987_654_321;
        let kvcomm_dir = synth.source_account_dir.join("kvcomm");
        must_ok(fs::create_dir_all(&kvcomm_dir), "创建 kvcomm 目录");
        must_ok(
            fs::write(kvcomm_dir.join(format!("key_{code}_0.statistic")), b"synthetic"),
            "写入合成 kvcomm 统计文件",
        );

        let (raw_key, _) = derive_synthetic_emoticon_keys(code, &synth.wxid);
        let gif_plain = synthetic_gif_bytes();
        let gif_cipher = aes128_cbc_encrypt_pkcs7(&raw_key, &gif_plain);
        let md5_gif = "ab12cd34ef5600112233445566778899";
        let persist_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Persist")
            .join("ab");
        must_ok(fs::create_dir_all(&persist_dir), "创建 Persist 分桶目录");
        must_ok(
            fs::write(persist_dir.join(md5_gif), &gif_cipher),
            "写入 CBC 加密 GIF",
        );

        let first = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_gif,
            None,
            ViewerImageVariant::Original,
            "首次懒加载解密 4.x CBC 表情",
        );
        assert_eq!(first.status, ResolvedMediaStatus::Decoded);
        assert_eq!(first.mime_type.as_deref(), Some("image/gif"));
        assert!(!first.cache_hit);
        let cache_key = must_ok(first.cache_key.ok_or("missing cache_key"), "读取缓存键");
        let cached_bytes = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &cache_key),
            "读取已解码 GIF 缓存",
        );
        assert_eq!(cached_bytes, gif_plain);

        {
            let guard = state.lock_inner();
            let session = must_ok(
                guard.session.as_ref().ok_or("missing session"),
                "检查已缓存表情密钥",
            );
            assert!(
                session
                    .verified_emoticon_key
                    .as_ref()
                    .is_some_and(EmoticonKeySpec::is_sample_verified)
            );
        }

        let second = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_gif,
            None,
            ViewerImageVariant::Original,
            "二次请求应命中 media-cache",
        );
        assert_eq!(second.status, ResolvedMediaStatus::Decoded);
        assert!(second.cache_hit);
        assert_eq!(second.cache_key.as_deref(), Some(cache_key.as_str()));
    }

    #[test]
    fn emoji_4x_business_persist_cbc_ascii_hex_candidate_decrypt() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        save_vault_for_synthetic_account(&temp.path().join("workspace"), &synth, None);
        let state = ViewerState::default();
        let code: u64 = 246_813_579;
        let kvcomm_dir = synth.source_account_dir.join("kvcomm");
        must_ok(fs::create_dir_all(&kvcomm_dir), "创建 kvcomm 目录");
        must_ok(
            fs::write(kvcomm_dir.join(format!("key_{code}_0.statistic")), b"synthetic"),
            "写入合成 kvcomm 统计文件",
        );

        let (_, ascii_hex_key) = derive_synthetic_emoticon_keys(code, &synth.wxid);
        let png_plain = synthetic_png_bytes();
        let png_cipher = aes128_cbc_encrypt_pkcs7(&ascii_hex_key, &png_plain);
        let md5_png = "cd9900112233445566778899aabbccdd";
        let persist_png_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Persist")
            .join("cd");
        must_ok(fs::create_dir_all(&persist_png_dir), "创建 PNG 分桶目录");
        must_ok(
            fs::write(persist_png_dir.join(md5_png), &png_cipher),
            "写入 ASCII-Hex CBC 加密 PNG",
        );

        let png_res = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_png,
            None,
            ViewerImageVariant::Original,
            "使用前 16 位 hex 候选密钥解密 PNG 表情",
        );
        assert_eq!(png_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(png_res.mime_type.as_deref(), Some("image/png"));
        let png_key = must_ok(png_res.cache_key.ok_or("missing png key"), "获取 PNG 缓存键");
        let cached_png = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &png_key),
            "读取已解码 PNG 缓存",
        );
        assert_eq!(cached_png, png_plain);
    }

    #[test]
    fn emoji_cache_year_month_plaintext_and_24_month_cap() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        save_vault_for_synthetic_account(&temp.path().join("workspace"), &synth, None);
        let state = ViewerState::default();

        // 1. cache/2025-11/Emoticon/<bucket>/<md5> 明文 GIF
        let md5_nov = "11223344556677889900aabbccddeeff";
        let gif_plain = synthetic_gif_bytes();
        let nov_dir = synth
            .source_account_dir
            .join("cache")
            .join("2025-11")
            .join("Emoticon")
            .join("11");
        must_ok(fs::create_dir_all(&nov_dir), "创建 cache/2025-11/Emoticon/11");
        must_ok(fs::write(nov_dir.join(md5_nov), &gif_plain), "写入明文缓存表情");

        let res_nov = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some(md5_nov.to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: Some(1_764_319_000),
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Emoji,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "探测 cache/YYYY-MM/Emoticon 明文表情",
        );
        assert_eq!(res_nov.status, ResolvedMediaStatus::Decoded);
        assert_eq!(res_nov.mime_type.as_deref(), Some("image/gif"));

        // 2. 验证超过 24 个月时：无 timestamp 倒序仅扫描最近 24 个月；传入对应 timestamp 则优先命中该月
        for month in 1..=12 {
            for year in [2023_u32, 2024_u32] {
                let d = synth
                    .source_account_dir
                    .join("cache")
                    .join(format!("{year:04}-{month:02}"))
                    .join("Emoticon");
                must_ok(fs::create_dir_all(&d), "创建历史月份目录");
            }
        }
        let d2025_03 = synth
            .source_account_dir
            .join("cache")
            .join("2025-03")
            .join("Emoticon");
        must_ok(fs::create_dir_all(&d2025_03), "创建 2025-03 目录");

        let md5_old = "ff00112233445566778899aabbccddee";
        let old_bucket = synth
            .source_account_dir
            .join("cache")
            .join("2023-01")
            .join("Emoticon")
            .join("ff");
        must_ok(fs::create_dir_all(&old_bucket), "创建 2023-01 分桶");
        let old_file = old_bucket.join(md5_old);
        must_ok(fs::write(&old_file, &gif_plain), "写入 2023-01 表情");

        let (no_ts_orig, _) = probe_local_emoji_candidates(&synth.source_account_dir, md5_old, None);
        assert!(
            no_ts_orig.is_none(),
            "超过 24 个月上限的最旧目录在无 timestamp 时不应无限扫描"
        );

        // 2023-01-15 00:00:00 UTC = 1_673_740_800
        let (with_ts_orig, _) = probe_local_emoji_candidates(
            &synth.source_account_dir,
            md5_old,
            Some(1_673_740_800),
        );
        assert!(
            with_ts_orig.is_some(),
            "传入 2023-01 timestamp 时应优先探测当月目录"
        );

        // 3. 验证扁平 emoticon/Persist 与 3.x 兼容目录探测
        let md5_flat = "22334455667788990011223344556677";
        let flat_persist = synth.source_account_dir.join("emoticon").join("Persist");
        must_ok(fs::create_dir_all(&flat_persist), "创建扁平 emoticon/Persist");
        must_ok(fs::write(flat_persist.join(md5_flat), &gif_plain), "写入扁平表情");
        let (flat_hit, _) =
            probe_local_emoji_candidates(&synth.source_account_dir, md5_flat, None);
        assert!(flat_hit.is_some());

        let md5_legacy = "33445566778899001122334455667788";
        let legacy_dir = synth.source_account_dir.join("msg").join("emoticon").join("33");
        must_ok(fs::create_dir_all(&legacy_dir), "创建 msg/emoticon 分桶");
        must_ok(
            fs::write(legacy_dir.join(format!("{md5_legacy}.png")), synthetic_png_bytes()),
            "写入 msg/emoticon PNG",
        );
        let (legacy_hit, _) =
            probe_local_emoji_candidates(&synth.source_account_dir, md5_legacy, None);
        assert!(legacy_hit.is_some());
    }

    #[test]
    fn emoji_wxgf_persist_without_ffmpeg_falls_back_to_encrypted_thumb() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        save_vault_for_synthetic_account(&temp.path().join("workspace"), &synth, None);
        let state = ViewerState::default();

        let code: u64 = 135_792_468;
        let kvcomm_dir = synth.source_account_dir.join("kvcomm");
        must_ok(fs::create_dir_all(&kvcomm_dir), "创建 kvcomm 目录");
        must_ok(
            fs::write(kvcomm_dir.join(format!("key_{code}_0.statistic")), b"synthetic"),
            "写入合成 kvcomm 统计文件",
        );

        let (raw_key, _) = derive_synthetic_emoticon_keys(code, &synth.wxid);
        let plain_thumb_png = synthetic_png_bytes();
        let enc_thumb_png = aes128_cbc_encrypt_pkcs7(&raw_key, &plain_thumb_png);
        let enc_wxgf = aes128_cbc_encrypt_pkcs7(&raw_key, &synthetic_wxam_bytes());

        // 1. 加密 Persist(wxgf) + 加密 Thumb(PNG)，未配置 ffmpeg -> 诚实降级并解码出加密 Thumb
        let md5_enc = "44556677889900112233445566778899";
        let persist_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Persist")
            .join("44");
        let thumb_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Thumb")
            .join("44");
        must_ok(fs::create_dir_all(&persist_dir), "创建 Persist 目录");
        must_ok(fs::create_dir_all(&thumb_dir), "创建 Thumb 目录");
        must_ok(fs::write(persist_dir.join(md5_enc), &enc_wxgf), "写入加密 wxgf Persist");
        must_ok(
            fs::write(thumb_dir.join(format!("{md5_enc}.thumb")), &enc_thumb_png),
            "写入加密 Thumb PNG",
        );

        let orig_fallback = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_enc,
            None,
            ViewerImageVariant::Original,
            "无 ffmpeg 时加密 wxgf 应诚实降级并解码加密 Thumb",
        );
        assert_eq!(orig_fallback.status, ResolvedMediaStatus::FallbackThumbnail);
        assert_eq!(orig_fallback.mime_type.as_deref(), Some("image/png"));
        assert!(
            orig_fallback
                .fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("ffmpeg"))
        );
        let thumb_key = must_ok(
            orig_fallback.cache_key.ok_or("missing fallback thumb key"),
            "提取降级 Thumb 缓存键",
        );
        let decoded_thumb = must_ok(
            read_cached_media_bytes_with_paths(&paths, &state, &thumb_key),
            "读取已解码加密 Thumb 缓存",
        );
        assert_eq!(decoded_thumb, plain_thumb_png);

        let direct_thumb = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_enc,
            None,
            ViewerImageVariant::Thumb,
            "直接请求加密 Thumb 应返回 Decoded",
        );
        assert_eq!(direct_thumb.status, ResolvedMediaStatus::Decoded);
        assert!(direct_thumb.cache_hit);
        assert_eq!(direct_thumb.cache_key.as_deref(), Some(thumb_key.as_str()));

        // 2. 缺失 Persist、仅存在 cache/<YYYY-MM>/Emoticon/<bucket>/<md5>_t 加密缩略图时，Original 请求也能回退解码
        let md5_only_thumb = "55667788990011223344556677889900";
        let cache_thumb_dir = synth
            .source_account_dir
            .join("cache")
            .join("2025-11")
            .join("Emoticon")
            .join("55");
        must_ok(fs::create_dir_all(&cache_thumb_dir), "创建 cache Thumb 分桶");
        must_ok(
            fs::write(
                cache_thumb_dir.join(format!("{md5_only_thumb}_t")),
                &enc_thumb_png,
            ),
            "写入 cache 加密 _t 缩略图",
        );
        let only_thumb_res = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            md5_only_thumb,
            Some(1_764_319_000),
            ViewerImageVariant::Original,
            "仅存在加密 _t 缩略图时 Original 请求应回退解码",
        );
        assert_eq!(only_thumb_res.status, ResolvedMediaStatus::FallbackThumbnail);
        assert_eq!(only_thumb_res.mime_type.as_deref(), Some("image/png"));
        assert!(only_thumb_res.cache_key.is_some());
    }

    #[test]
    fn emoji_probe_blocks_path_traversal_and_symlink_escape() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let state = ViewerState::default();

        // 1. 路径穿越与非法字符拦截
        for bad_md5 in [
            "",
            "   ",
            "../secret",
            "..\\secret",
            "ab/cd1234",
            "not_hex_zzzzzzzzzzzzzzzzzzzzzz",
        ] {
            let (orig, thumb) =
                probe_local_emoji_candidates(&synth.source_account_dir, bad_md5, None);
            assert!(orig.is_none(), "非法 md5 `{bad_md5}` 不应返回原图路径");
            assert!(thumb.is_none(), "非法 md5 `{bad_md5}` 不应返回缩略图路径");
        }

        let err = must_err(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: Some("../secret".to_owned()),
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: None,
                    timestamp: None,
                    session_id: synth.direct_session_id,
                    kind: ViewerImageKind::Emoji,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "对外接口必须拒绝路径穿越 MD5",
        );
        assert_eq!(err.code, "INVALID_ARGUMENT");

        // 2. 越界文件与符号链接逃逸拦截
        let outside_secret = temp.path().join("outside_secret.png");
        must_ok(
            fs::write(&outside_secret, synthetic_png_bytes()),
            "写入源根目录外的敏感样本",
        );
        let canonical_root = must_ok(
            fs::canonicalize(&synth.source_account_dir),
            "规范化源账号根目录",
        );
        assert!(
            verify_existing_file_within_root(&canonical_root, &outside_secret).is_none(),
            "根目录外文件必须被 verify_existing_file_within_root 拦截"
        );

        let escape_md5 = "667788990011223344556677889900aa";
        let persist_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Persist")
            .join("66");
        must_ok(fs::create_dir_all(&persist_dir), "创建 Persist 逃逸测试目录");
        let link_path = persist_dir.join(escape_md5);

        #[cfg(windows)]
        let symlink_created = std::os::windows::fs::symlink_file(&outside_secret, &link_path).is_ok();
        #[cfg(unix)]
        let symlink_created = std::os::unix::fs::symlink(&outside_secret, &link_path).is_ok();

        if symlink_created {
            let (orig, thumb) =
                probe_local_emoji_candidates(&synth.source_account_dir, escape_md5, None);
            assert!(
                orig.is_none() && thumb.is_none(),
                "指向源目录外的符号链接文件必须被安全过滤"
            );
        }
    }

    #[test]
    fn viewer_account_context_reflects_custom_sidecar_and_none_ffmpeg_sources() {
        let (temp, paths, _synth) = setup_synthetic_viewer_env();

        // 1. 无 custom 且无 sidecar -> None / false
        let empty_exe_dir = temp.path().join("exe_empty");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");
        let state_none = ViewerState::with_ffmpeg_exe_dir(Some(empty_exe_dir.clone()));
        let ctx_none = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_none),
            "无 ffmpeg 浏览上下文",
        );
        assert_eq!(ctx_none.ffmpeg_source, FfmpegSource::None);
        assert!(!ctx_none.has_ffmpeg_configured);

        // 2. 无 custom 且宿主 binaries/ 存在内置 sidecar -> Sidecar / true
        let sidecar_exe_dir = temp.path().join("exe_sidecar");
        let sidecar_bin = sidecar_exe_dir
            .join("binaries")
            .join("ffmpeg-x86_64-pc-windows-msvc.exe");
        must_ok(
            fs::create_dir_all(sidecar_exe_dir.join("binaries")),
            "创建 binaries 目录",
        );
        must_ok(fs::write(&sidecar_bin, b"sidecar-stub"), "写入 sidecar 桩文件");
        let state_sidecar = ViewerState::with_ffmpeg_exe_dir(Some(sidecar_exe_dir));
        let ctx_sidecar = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_sidecar),
            "sidecar 浏览上下文",
        );
        assert_eq!(ctx_sidecar.ffmpeg_source, FfmpegSource::Sidecar);
        assert!(ctx_sidecar.has_ffmpeg_configured);

        // 3. 配置缺失的自定义路径 -> 自动回退至内置 sidecar
        let mut cfg = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg.ffmpeg_path = Some(
            temp.path()
                .join("missing_custom")
                .join("ffmpeg.exe")
                .to_string_lossy()
                .into_owned(),
        );
        let _ = must_ok(
            save_global_config_with_paths_and_viewer(&paths, cfg, &state_sidecar),
            "保存缺失自定义路径",
        );
        let ctx_fallback = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_sidecar),
            "缺失自定义路径应回退 sidecar",
        );
        assert_eq!(ctx_fallback.ffmpeg_source, FfmpegSource::Sidecar);
        assert!(ctx_fallback.has_ffmpeg_configured);

        // 4. 配置合法存在的自定义路径 -> Custom 优先于 Sidecar
        let custom_bin = temp.path().join("custom_bin").join("ffmpeg.exe");
        must_ok(
            fs::create_dir_all(temp.path().join("custom_bin")),
            "创建自定义目录",
        );
        must_ok(fs::write(&custom_bin, b"custom-stub"), "写入自定义桩文件");
        let mut cfg_custom = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg_custom.ffmpeg_path = Some(custom_bin.to_string_lossy().into_owned());
        let _ = must_ok(
            save_global_config_with_paths_and_viewer(&paths, cfg_custom, &state_sidecar),
            "保存合法自定义路径",
        );
        let ctx_custom = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_sidecar),
            "自定义 ffmpeg 浏览上下文",
        );
        assert_eq!(ctx_custom.ffmpeg_source, FfmpegSource::Custom);
        assert!(ctx_custom.has_ffmpeg_configured);

        // 5. 伪造在 xwechat_files 内的 sidecar 必须被拒绝
        let mut cfg_clear = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg_clear.ffmpeg_path = None;
        let _ = must_ok(
            save_global_config_with_paths_and_viewer(&paths, cfg_clear, &state_sidecar),
            "清空自定义路径",
        );
        let bad_exe_dir = temp.path().join("xwechat_files").join("fake_host");
        must_ok(fs::create_dir_all(&bad_exe_dir), "创建微信目录内伪造宿主目录");
        must_ok(
            fs::write(bad_exe_dir.join("ffmpeg.exe"), b"evil"),
            "写入伪造 sidecar",
        );
        let state_bad = ViewerState::with_ffmpeg_exe_dir(Some(bad_exe_dir));
        let ctx_bad = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_bad),
            "伪造微信目录 sidecar 必须被拦截",
        );
        assert_eq!(ctx_bad.ffmpeg_source, FfmpegSource::None);
        assert!(!ctx_bad.has_ffmpeg_configured);

        // 6. 无 custom 且无 sidecar 时，系统 PATH 存在合法 ffmpeg -> SystemPath / true
        let sys_dir = temp.path().join("sys_path_bin");
        must_ok(fs::create_dir_all(&sys_dir), "创建系统 PATH 测试目录");
        #[cfg(windows)]
        let sys_bin_name = "ffmpeg.exe";
        #[cfg(not(windows))]
        let sys_bin_name = "ffmpeg";
        must_ok(
            fs::write(sys_dir.join(sys_bin_name), b"sys-path-stub"),
            "写入系统 PATH 桩文件",
        );
        let path_env = must_ok(std::env::join_paths([sys_dir]), "构造 PATH 环境变量");
        let state_sys = ViewerState::with_ffmpeg_sources(Some(empty_exe_dir), Some(path_env));
        let ctx_sys = must_ok(
            get_viewer_account_context_with_paths(&paths, &state_sys),
            "system_path 浏览上下文",
        );
        assert_eq!(ctx_sys.ffmpeg_source, FfmpegSource::SystemPath);
        assert!(ctx_sys.has_ffmpeg_configured);
    }

    #[test]
    fn invalidate_all_waits_for_active_readers_before_closing_connections() {
        let (_temp, paths, synth) = setup_synthetic_viewer_env();

        let viewer = ViewerState::default();
        let _ = must_ok(
            get_viewer_account_context_with_paths(&paths, &viewer),
            "预热会话",
        );
        assert!(viewer.has_cached_session());

        let read_guard = must_ok(
            viewer.acquire_read_guard(&synth.account_id),
            "获取只读守卫",
        );
        let viewer_bg = viewer.clone();
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished_bg = Arc::clone(&finished);
        let handle = thread::spawn(move || {
            viewer_bg.invalidate_all();
            finished_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        thread::sleep(Duration::from_millis(60));
        assert!(
            !finished.load(std::sync::atomic::Ordering::SeqCst),
            "在途读者未归零前 invalidate_all 不得提前关闭连接"
        );
        drop(read_guard);
        must_ok(handle.join(), "等待失效线程结束");
        assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!viewer.has_cached_session());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_emoticon_key_fallback_and_safe_save_cached_media_as() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace = temp.path().join("workspace");
        let scratch = temp.path().join("_em_vault_scratch");
        must_ok(fs::create_dir_all(&scratch), "mkdir vault scratch");

        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "parse master key");
        let enc_db = synth.source_account_dir.join("db_storage").join("contact.db");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &enc_db,
                &key,
                [0x35_u8; SALT_SIZE],
                &["CREATE TABLE contact(username TEXT PRIMARY KEY);"],
            ),
            "write encrypted contact.db",
        );

        let em_key_bytes = [0x42_u8; 16];
        let mut ks = KeySet::with_master_key(key);
        ks.emoticon_key = Some(chatfolio_core_crypto::OfflineEmoticonKey::from_raw(
            em_key_bytes,
        ));
        let meta = VaultMetadata::new(
            &synth.account_id,
            &synth.wxid,
            AccountSourceKind::OfflineDirectory,
            synth
                .source_account_dir
                .join("db_storage")
                .to_string_lossy()
                .as_ref(),
        )
        .with_xwechat_files_dir(synth.source_account_dir.to_string_lossy().as_ref());
        must_ok(save_verified_vault(&workspace, &meta, &ks, &[]), "save vault");

        // 无 kvcomm 目录时，应通过 vault.dpapi 离线 emoticon_key 兜底解码并经样本魔数头校验
        let em_md5 = "cc33dd44ee5500112233445566778899";
        let persist_dir = synth
            .source_account_dir
            .join("business")
            .join("emoticon")
            .join("Persist")
            .join("cc");
        must_ok(fs::create_dir_all(&persist_dir), "mkdir persist");
        let gif_plain = synthetic_gif_bytes();
        let gif_cipher = aes128_cbc_encrypt_pkcs7(&em_key_bytes, &gif_plain);
        must_ok(fs::write(persist_dir.join(em_md5), &gif_cipher), "write encrypted emoji");

        let state = ViewerState::default();
        let ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "获取浏览上下文",
        );
        assert!(ctx.has_emoticon_key);

        let resolved = resolve_emoji_for_test(
            &paths,
            &state,
            &synth.direct_session_id,
            em_md5,
            None,
            ViewerImageVariant::Original,
            "无 kvcomm 时离线 emoticon_key 兜底解码",
        );
        assert_eq!(resolved.status, ResolvedMediaStatus::Decoded);
        assert_eq!(resolved.mime_type.as_deref(), Some("image/gif"));
        let cache_key = resolved
            .cache_key
            .clone()
            .unwrap_or_else(|| panic!("应返回表情 cache_key"));

        // 另存为到安全外部路径应成功原子落盘
        let safe_export_file = temp.path().join("user_exports").join("sticker.gif");
        let save_res = must_ok(
            save_cached_media_to_path_with_paths(
                &paths,
                &state,
                &SaveCachedMediaInput {
                    account_id: Some(synth.account_id.clone()),
                    cache_key: cache_key.clone(),
                    destination_path: Some(safe_export_file.to_string_lossy().into_owned()),
                    suggested_file_name: None,
                },
                false,
            ),
            "安全外部路径另存为应成功",
        );
        assert!(save_res.saved);
        assert!(!save_res.cancelled);
        assert_eq!(
            must_ok(fs::read(&safe_export_file), "读取另存为文件"),
            gif_plain
        );

        // 红线拦截：禁止保存到 workspace（含 db/、vault.dpapi、fts.db）与 xwechat_files
        let forbidden_targets = [
            workspace.join("config.json"),
            workspace
                .join("accounts")
                .join(&synth.account_id)
                .join("db")
                .join("hijack.gif"),
            workspace
                .join("accounts")
                .join(&synth.account_id)
                .join("vault.dpapi"),
            workspace
                .join("accounts")
                .join(&synth.account_id)
                .join("fts.db"),
            synth.source_account_dir.join("msg").join("hijack.gif"),
        ];
        for bad_dest in forbidden_targets {
            let err = must_err(
                save_cached_media_to_path_with_paths(
                    &paths,
                    &state,
                    &SaveCachedMediaInput {
                        account_id: None,
                        cache_key: cache_key.clone(),
                        destination_path: Some(bad_dest.to_string_lossy().into_owned()),
                        suggested_file_name: None,
                    },
                    false,
                ),
                &format!("受保护路径 `{}` 必须被拦截", bad_dest.display()),
            );
            assert_eq!(err.code, "INVALID_ARGUMENT");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rec_submedia_probe_and_emoticon_db_enrichment_work_end_to_end() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace = temp.path().join("workspace");
        save_vault_for_synthetic_account(&workspace, &synth, None);

        // 1. 构造只读 emoticon.db 与 message_0.db 中的一条无 productid 表情（应由 emoticon.db 回填标题与宽高）
        let em_md5 = "11112222333344445555666677778888";
        let emoticon_sql = format!(
            "CREATE TABLE kNonStoreEmoticonTable (md5 TEXT PRIMARY KEY, caption TEXT, width INTEGER, height INTEGER, product_id TEXT, cdn_url TEXT, aes_key TEXT);
             INSERT INTO kNonStoreEmoticonTable VALUES ('{em_md5}', '开心转圈', 180, 180, 'com.synthetic.emote', 'https://example.invalid/cdn', 'SECRET_KEY');"
        );
        let em_scratch = temp.path().join("_em_db_scratch");
        must_ok(fs::create_dir_all(&em_scratch), "mkdir em scratch");
        let em_db_bytes = must_ok(
            build_plaintext_sqlite_with_reserve(&em_scratch, "emoticon.db", &[&emoticon_sql]),
            "build emoticon.db",
        );
        must_ok(
            fs::write(
                workspace
                    .join("accounts")
                    .join(&synth.account_id)
                    .join("db")
                    .join("emoticon.db"),
                em_db_bytes,
            ),
            "write emoticon.db into workspace",
        );

        // 写入该 MD5 的 synthetic emoji 消息进 synthetic message_0.db（如果尚不存在，仅通过 Rec 测试验证 emoticon.db flag 与 lookup）
        let rec_dir = synth
            .source_account_dir
            .join("msg")
            .join("attach")
            .join(format!("{:032x}", 0_u128));
        // 计算精确 session_id MD5 路径：直接借助 AccountDb::probe_record_media_candidates 验证或通过 attach/<sess_md5>/2026-11/Rec
        let sess_digest = test_md5_digest(synth.direct_session_id.as_bytes());
        let mut sess_hex = String::with_capacity(32);
        for b in sess_digest {
            use core::fmt::Write as _;
            let _ = write!(sess_hex, "{b:02x}");
        }
        let _ = rec_dir;
        let real_rec_dir = synth
            .source_account_dir
            .join("msg")
            .join("attach")
            .join(sess_hex)
            .join("2026-11")
            .join("Rec");
        must_ok(fs::create_dir_all(&real_rec_dir), "mkdir Rec dir");
        let png_bytes = synthetic_png_bytes();
        let v1_rec: Vec<u8> = png_bytes.iter().map(|&b| b ^ 0x41).collect();
        must_ok(
            fs::write(real_rec_dir.join("rec_item_99.dat"), v1_rec),
            "write Rec submedia file",
        );

        let state = ViewerState::default();
        let ctx = must_ok(
            get_viewer_account_context_with_paths(&paths, &state),
            "获取含 emoticon.db 上下文",
        );
        assert!(ctx.has_emoticon_db);

        // 通过 record_data_id 解析 Rec 子目录合并转发图片
        let rec_res = must_ok(
            resolve_viewer_image_with_paths(
                &paths,
                &state,
                &ResolveViewerImageInput {
                    md5: None,
                    local_file_stem: None,
                    thumb_md5: None,
                    record_data_id: Some("rec_item_99".to_owned()),
                    timestamp: Some(1_764_316_850),
                    session_id: synth.direct_session_id.clone(),
                    kind: ViewerImageKind::Image,
                    variant: ViewerImageVariant::Original,
                },
            ),
            "通过 record_data_id 解析合并转发 Rec 子媒体",
        );
        assert_eq!(rec_res.status, ResolvedMediaStatus::Decoded);
        assert_eq!(rec_res.mime_type.as_deref(), Some("image/png"));
        let rec_bytes = must_ok(
            read_cached_media_bytes_with_paths(
                &paths,
                &state,
                rec_res.cache_key.as_deref().unwrap_or_default(),
            ),
            "读取 Rec 子媒体缓存",
        );
        assert_eq!(rec_bytes, png_bytes);

        // 验证 enrich_viewer_messages_with_emoticon_db 能从只读 emoticon.db 补齐标题与尺寸且不泄露 URL/密钥
        let db = must_ok(
            AccountDb::open_db_dir(
                &workspace
                    .join("accounts")
                    .join(&synth.account_id)
                    .join("db"),
                &synth.wxid,
                Some(&synth.source_account_dir),
            ),
            "打开含 emoticon.db 的 AccountDb",
        );
        let mut dtos = vec![ViewerMessageDto {
            local_id: 9001,
            server_id: 9001,
            session_id: synth.direct_session_id,
            sender_id: "wxid_synthetic_alice".to_owned(),
            sender_name: "Alice".to_owned(),
            is_self: false,
            timestamp: 1_764_316_850,
            text: "[表情]".to_owned(),
            shard: "message_0.db".to_owned(),
            raw_type: 47,
            full_local_type: 47,
            compress_flag: 0,
            was_zstd_compressed: false,
            content: ViewerMessageContentDto::Emoji {
                md5: Some(em_md5.to_owned()),
                product_id: None,
                local_cache_key: None,
                width: None,
                height: None,
                caption: None,
                card: ViewerInfoCardDto {
                    category: ViewerInfoCardCategory::Emoji,
                    title: "[表情]".to_owned(),
                    subtitle: None,
                    details: Vec::new(),
                },
            },
        }];
        enrich_viewer_messages_with_emoticon_db(&db, &mut dtos);
        let ViewerMessageContentDto::Emoji {
            caption,
            width,
            height,
            product_id,
            ..
        } = &dtos[0].content
        else {
            panic!("expected Emoji DTO");
        };
        assert_eq!(caption.as_deref(), Some("开心转圈"));
        assert_eq!(*width, Some(180));
        assert_eq!(*height, Some(180));
        assert_eq!(product_id.as_deref(), Some("com.synthetic.emote"));
    }

    fn encode_test_pb_varint(mut val: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = u8::try_from(val & 0x7F).unwrap_or(0);
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn build_test_voice_packed_info_5_2(text: &str) -> Vec<u8> {
        let mut inner = Vec::new();
        encode_test_pb_varint(1 << 3, &mut inner);
        encode_test_pb_varint(1, &mut inner);
        encode_test_pb_varint((2 << 3) | 2, &mut inner);
        encode_test_pb_varint(u64::try_from(text.len()).unwrap_or(0), &mut inner);
        inner.extend_from_slice(text.as_bytes());

        let mut outer = Vec::new();
        encode_test_pb_varint(1 << 3, &mut outer);
        encode_test_pb_varint(2, &mut outer);
        encode_test_pb_varint((5 << 3) | 2, &mut outer);
        encode_test_pb_varint(u64::try_from(inner.len()).unwrap_or(0), &mut outer);
        outer.extend_from_slice(&inner);
        outer
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn voice_transcript_dto_and_save_wav_respects_protected_paths() {
        use core::fmt::Write as _;

        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace = temp.path().join("workspace");
        save_vault_for_synthetic_account(&workspace, &synth, None);

        let db_dir = workspace.join("accounts").join(&synth.account_id).join("db");
        let msg0_path = db_dir.join("message_0.db");
        let direct_table = {
            let conn = must_ok(
                chatfolio_core_db::open_readonly_sqlite(&msg0_path),
                "open message_0.db readonly",
            );
            must_ok(
                conn.query_row(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name LIMIT 1",
                    [],
                    |r| r.get::<_, String>(0),
                ),
                "find direct table",
            )
        };
        let pb_transcript = build_test_voice_packed_info_5_2("明早十点同步语音转文字");
        let mut pb_hex = String::with_capacity(pb_transcript.len() * 2);
        for b in &pb_transcript {
            let _ = write!(pb_hex, "{b:02X}");
        }
        let voice_xml = r#"<msg><voicemsg voicelength="4200" voiceformat="4" clientmsgid="voice_trans_01" /></msg>"#;
        let sql = format!(
            "CREATE TABLE Name2Id (id INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id (id, user_name) VALUES (1, '{wxid}');
             INSERT INTO Name2Id (id, user_name) VALUES (2, '{direct}');
             CREATE TABLE \"{direct_table}\" (
                 local_id INTEGER PRIMARY KEY,
                 server_id INTEGER,
                 local_type INTEGER,
                 real_sender_id INTEGER,
                 create_time INTEGER,
                 WCDB_CT_message_content INTEGER DEFAULT 0,
                 message_content BLOB,
                 packed_info_data BLOB
             );
             INSERT INTO \"{direct_table}\" VALUES (911, 790911, 34, 2, 1764400500, 0, CAST('{voice_xml}' AS BLOB), X'{pb_hex}');",
            wxid = synth.wxid,
            direct = synth.direct_session_id,
        );
        must_ok(
            build_plaintext_sqlite_with_reserve(&db_dir, "message_2.db", &[&sql]),
            "build message_2.db with voice transcript",
        );

        let voice_dir = synth.source_account_dir.join("msg").join("voice");
        must_ok(fs::create_dir_all(&voice_dir), "mkdir msg/voice");
        must_ok(
            fs::write(voice_dir.join("voice_trans_01.silk"), synthetic_valid_silk_v3_bytes()),
            "write synthetic silk file",
        );

        let state = ViewerState::default();
        let page = must_ok(
            get_session_messages_with_paths(
                &paths,
                &state,
                &GetSessionMessagesInput {
                    session_id: synth.direct_session_id.clone(),
                    before: None,
                    limit: 20,
                },
            ),
            "load messages with voice transcript",
        );
        let Some(voice_msg) = page.messages.iter().find(|m| m.local_id == 911) else {
            panic!("expected synthetic voice msg 911");
        };
        let ViewerMessageContentDto::Voice {
            length_ms,
            transcript,
            client_msg_id,
            ..
        } = &voice_msg.content
        else {
            panic!("expected ViewerMessageContentDto::Voice");
        };
        assert_eq!(*length_ms, Some(4200));
        assert_eq!(client_msg_id.as_deref(), Some("voice_trans_01"));
        assert_eq!(transcript.as_deref(), Some("明早十点同步语音转文字"));

        let resolved = must_ok(
            resolve_viewer_voice_with_paths(
                &paths,
                &state,
                &ResolveViewerVoiceInput {
                    session_id: synth.direct_session_id,
                    local_id: 911,
                    server_id: 790_911,
                    client_msg_id: Some("voice_trans_01".to_owned()),
                },
            ),
            "decode voice to wav",
        );
        let Some(cache_key) = resolved.cache_key else {
            panic!("expected decoded wav cache_key");
        };
        assert!(
            Path::new(&cache_key)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        );

        let safe_wav = temp.path().join("exports").join("saved_voice.wav");
        let saved = must_ok(
            save_cached_media_to_path_with_paths(
                &paths,
                &state,
                &SaveCachedMediaInput {
                    account_id: Some(synth.account_id.clone()),
                    cache_key: cache_key.clone(),
                    destination_path: Some(safe_wav.to_string_lossy().into_owned()),
                    suggested_file_name: Some("voice.wav".to_owned()),
                },
                false,
            ),
            "save wav to safe destination",
        );
        assert!(saved.saved);
        let wav_bytes = must_ok(fs::read(&safe_wav), "read exported wav");
        assert!(wav_bytes.starts_with(b"RIFF"));
        assert_eq!(&wav_bytes[8..12], b"WAVE");

        for bad_dest in [
            workspace.join("voice.wav"),
            workspace
                .join("accounts")
                .join(&synth.account_id)
                .join("db")
                .join("bad.wav"),
            workspace
                .join("accounts")
                .join(&synth.account_id)
                .join("vault.dpapi"),
            synth.source_account_dir.join("msg").join("bad.wav"),
            temp.path().join("exports").join("..").join("bad.wav"),
        ] {
            let err = must_err(
                save_cached_media_to_path_with_paths(
                    &paths,
                    &state,
                    &SaveCachedMediaInput {
                        account_id: None,
                        cache_key: cache_key.clone(),
                        destination_path: Some(bad_dest.to_string_lossy().into_owned()),
                        suggested_file_name: None,
                    },
                    false,
                ),
                &format!("受保护路径 `{}` 必须拦截 WAV 写出", bad_dest.display()),
            );
            assert_eq!(err.code, "INVALID_ARGUMENT");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn video_protocol_range_streaming_and_attachment_guards() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        let workspace = temp.path().join("workspace");
        save_vault_for_synthetic_account(&workspace, &synth, None);

        // 1. 写入视频文件与可执行高风险文件（.exe / .ps1）到只读源目录
        let video_dir = synth.source_account_dir.join("msg").join("video").join("2025-11");
        must_ok(fs::create_dir_all(&video_dir), "创建视频目录");
        let mut video_bytes = vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2'];
        for idx in 12_u8..=120 {
            video_bytes.push(idx);
        }
        must_ok(
            fs::write(video_dir.join(format!("{}.mp4", synth.missing_video_md5)), &video_bytes),
            "写入测试 MP4",
        );

        let file_dir = synth.source_account_dir.join("msg").join("file").join("2026-11");
        must_ok(fs::create_dir_all(&file_dir), "创建附件目录");
        must_ok(fs::write(file_dir.join("payload_installer.exe"), b"MZ_STUB"), "写入测试 EXE");

        let state = ViewerState::default();

        // 2. 解析视频应签发受控令牌 URL，且协议支持 Range 206 / 416 / HEAD
        let resolved_video = must_ok(
            resolve_viewer_video_with_paths(
                &paths,
                &state,
                &ResolveViewerVideoInput {
                    md5: Some(synth.missing_video_md5.clone()),
                    timestamp: Some(1_764_317_400),
                },
                false,
            ),
            "解析视频流令牌",
        );
        assert_eq!(resolved_video.status, "stream_ready");
        let Some(stream_url) = resolved_video.stream_url.as_deref() else {
            panic!("应返回视频流 URL");
        };
        let token = stream_url
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        assert_eq!(token.len(), 32);

        let range_req = must_ok(
            tauri::http::Request::builder()
                .method("GET")
                .uri(format!("http://chatfolio-media.localhost/video/{token}"))
                .header("Range", "bytes=10-25")
                .body(Vec::new()),
            "构造 Range 请求",
        );
        let range_resp = handle_video_protocol_request(&state, &range_req);
        assert_eq!(range_resp.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(range_resp.body().as_slice(), &video_bytes[10..=25]);
        assert_eq!(
            range_resp
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok()),
            Some(format!("bytes 10-25/{}", video_bytes.len()).as_str())
        );

        let oob_req = must_ok(
            tauri::http::Request::builder()
                .method("GET")
                .uri(format!("http://chatfolio-media.localhost/video/{token}"))
                .header("Range", "bytes=99999-")
                .body(Vec::new()),
            "构造越界 Range 请求",
        );
        let oob_resp = handle_video_protocol_request(&state, &oob_req);
        assert_eq!(oob_resp.status(), tauri::http::StatusCode::RANGE_NOT_SATISFIABLE);

        let head_req = must_ok(
            tauri::http::Request::builder()
                .method("HEAD")
                .uri(format!("http://chatfolio-media.localhost/video/{token}"))
                .body(Vec::new()),
            "构造 HEAD 请求",
        );
        let head_resp = handle_video_protocol_request(&state, &head_req);
        assert_eq!(head_resp.status(), tauri::http::StatusCode::OK);
        assert_eq!(head_resp.body().as_slice(), b"");

        // 3. 写入期间必须即时清零令牌，且未失效检查时若忙碌返回 503
        {
            let _wg = must_ok(state.acquire_write_guard(&synth.account_id), "获取账号写锁");
            let post_write = handle_video_protocol_request(&state, &range_req);
            assert_eq!(post_write.status(), tauri::http::StatusCode::NOT_FOUND);

            let t2 = state.register_video_stream_token(VideoStreamEntry {
                account_id: synth.account_id.clone(),
                file_path: video_dir.join(format!("{}.mp4", synth.missing_video_md5)),
                allowed_root: Some(synth.source_account_dir.clone()),
                mime_type: "video/mp4",
            });
            let busy_req = must_ok(
                tauri::http::Request::builder()
                    .method("GET")
                    .uri(format!("http://chatfolio-media.localhost/video/{t2}"))
                    .body(Vec::new()),
                "构造忙碌期间流请求",
            );
            let busy_resp = handle_video_protocol_request(&state, &busy_req);
            assert_eq!(busy_resp.status(), tauri::http::StatusCode::SERVICE_UNAVAILABLE);
        }

        // 4. PDF 附件允许打开且可安全流式另存；.exe 可执行文件严格禁止打开；受保护路径禁止写出
        let pdf_meta = must_ok(
            resolve_viewer_attachment_with_paths(
                &paths,
                &state,
                &ResolveViewerAttachmentInput {
                    md5: Some(synth.existing_file_md5.clone()),
                    file_name: Some("report.pdf".to_owned()),
                    timestamp: Some(1_764_316_950),
                },
                false,
            ),
            "解析 PDF 附件",
        );
        assert!(pdf_meta.exists_locally);
        assert!(pdf_meta.can_direct_open);
        assert_eq!(pdf_meta.extension.as_deref(), Some("pdf"));

        let exe_meta = must_ok(
            resolve_viewer_attachment_with_paths(
                &paths,
                &state,
                &ResolveViewerAttachmentInput {
                    md5: None,
                    file_name: Some("payload_installer.exe".to_owned()),
                    timestamp: Some(1_764_316_950),
                },
                false,
            ),
            "解析 EXE 附件",
        );
        assert!(exe_meta.exists_locally);
        assert!(!exe_meta.can_direct_open);
        let open_exe_err = must_err(
            open_viewer_attachment_with_paths(
                &paths,
                &state,
                &ResolveViewerAttachmentInput {
                    md5: None,
                    file_name: Some("payload_installer.exe".to_owned()),
                    timestamp: Some(1_764_316_950),
                },
                false,
            ),
            "禁止打开 .exe 附件",
        );
        assert_eq!(open_exe_err.code, "INVALID_ARGUMENT");

        let safe_pdf_dest = temp.path().join("exports").join("copied_report.pdf");
        let saved_pdf = must_ok(
            save_viewer_attachment_to_path_with_paths(
                &paths,
                &state,
                &SaveViewerAttachmentInput {
                    md5: Some(synth.existing_file_md5.clone()),
                    file_name: Some("report.pdf".to_owned()),
                    timestamp: Some(1_764_316_950),
                    suggested_file_name: None,
                    destination_path: Some(safe_pdf_dest.to_string_lossy().into_owned()),
                },
                false,
            ),
            "流式另存 PDF 附件",
        );
        assert!(saved_pdf.saved);
        assert!(must_ok(fs::read(&safe_pdf_dest), "读取另存 PDF").starts_with(b"%PDF-1.4"));

        let blocked_save_err = must_err(
            save_viewer_attachment_to_path_with_paths(
                &paths,
                &state,
                &SaveViewerAttachmentInput {
                    md5: Some(synth.existing_file_md5),
                    file_name: Some("report.pdf".to_owned()),
                    timestamp: Some(1_764_316_950),
                    suggested_file_name: None,
                    destination_path: Some(
                        synth
                            .source_account_dir
                            .join("msg")
                            .join("forbidden.pdf")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                },
                false,
            ),
            "禁止写入 xwechat_files 源目录",
        );
        assert_eq!(blocked_save_err.code, "INVALID_ARGUMENT");

        let rel_err = must_err(
            validate_safe_save_destination(Path::new("relative/out.jpg"), &[]),
            "拒绝相对路径另存为",
        );
        assert_eq!(rel_err.code, "INVALID_ARGUMENT");
        let xw_seg_err = must_err(
            validate_safe_save_destination(
                &temp.path().join("xwechat_files").join("acc").join("out.jpg"),
                &[],
            ),
            "拒绝 xwechat_files 路径段",
        );
        assert_eq!(xw_seg_err.code, "INVALID_ARGUMENT");
    }

    fn write_synthetic_cfpatch_for_page1(target_db: &Path, original_bytes: &[u8]) -> PathBuf {
        assert!(original_bytes.len() >= SQLCIPHER4_PAGE_SIZE);
        assert!(original_bytes.len().is_multiple_of(SQLCIPHER4_PAGE_SIZE));
        let page_size_u32 = u32::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);
        let original_target_len = u64::try_from(original_bytes.len()).unwrap_or(0);
        let original_page_count =
            u32::try_from(original_bytes.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1);

        let mut payload = Vec::with_capacity(4 + SQLCIPHER4_PAGE_SIZE);
        payload.extend_from_slice(&1_u32.to_le_bytes());
        payload.extend_from_slice(&original_bytes[..SQLCIPHER4_PAGE_SIZE]);
        let payload_sha256: [u8; 32] = Sha256::digest(&payload).into();

        let mut bytes = Vec::with_capacity(64 + payload.len());
        bytes.extend_from_slice(CFPATCH_MAGIC);
        bytes.extend_from_slice(&CFPATCH_VERSION.to_le_bytes());
        bytes.extend_from_slice(&page_size_u32.to_le_bytes());
        bytes.extend_from_slice(&original_page_count.to_le_bytes());
        bytes.extend_from_slice(&original_target_len.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&payload_sha256);
        bytes.extend_from_slice(&payload);

        let patch_path = cfpatch_path_for(target_db);
        must_ok(fs::write(&patch_path, &bytes), "写入合成 .cfpatch");
        patch_path
    }

    #[test]
    fn open_viewer_session_recovers_pending_cfpatch_and_respects_account_busy() {
        let (_temp, paths, synth) = setup_synthetic_viewer_env();
        let contact_db = synth.decrypted_db_dir.join("contact.db");
        let original_bytes = must_ok(fs::read(&contact_db), "读取原始 contact.db");

        // 构造残余 .cfpatch 与 .cfpatch.tmp，并破坏目标库第 1 页模拟覆写中断
        let patch_path = write_synthetic_cfpatch_for_page1(&contact_db, &original_bytes);
        let orphan_tmp = synth
            .decrypted_db_dir
            .join(".contact.db.999.cfpatch.tmp");
        must_ok(fs::write(&orphan_tmp, b"CFPATCH1-partial"), "写入残缺 .cfpatch.tmp");

        let mut corrupted = original_bytes.clone();
        corrupted[..SQLCIPHER4_PAGE_SIZE].fill(0xde);
        must_ok(fs::write(&contact_db, &corrupted), "模拟半写损坏 contact.db");

        let state = ViewerState::default();

        // 写守卫持有期间：必须立刻返回 ACCOUNT_BUSY，且不得提前修改 .cfpatch / .cfpatch.tmp
        let write_guard = must_ok(
            state.acquire_write_guard(&synth.account_id),
            "获取 AccountWriteGuard",
        );
        let busy_err = must_err(
            get_viewer_contact_with_paths(&paths, &state, &synth.direct_session_id),
            "写守卫持有期间读取联系人必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(busy_err.code, "ACCOUNT_BUSY");
        assert!(patch_path.exists());
        assert!(orphan_tmp.exists());
        drop(write_guard);

        // 释放写守卫后打开会话：自动回滚 .cfpatch 并清理残余 .cfpatch.tmp 后成功读取联系人
        let contact = must_ok(
            get_viewer_contact_with_paths(&paths, &state, &synth.direct_session_id),
            "打开会话前自愈恢复应成功返回联系人",
        );
        assert!(contact.is_some());
        assert!(!patch_path.exists());
        assert!(!orphan_tmp.exists());
        assert_eq!(
            must_ok(fs::read(&contact_db), "校验自愈后 contact.db 与故障前字节一致"),
            original_bytes
        );
    }

    #[test]
    fn live_swap_guard_preserves_video_stream_tokens_drains_readers_and_yields_when_busy() {
        let (temp, paths, synth) = setup_synthetic_viewer_env();
        save_vault_for_synthetic_account(&temp.path().join("workspace"), &synth, None);
        let video_dir = synth.source_account_dir.join("msg").join("video").join("2025-11");
        must_ok(fs::create_dir_all(&video_dir), "创建测试视频目录");
        let mut video_bytes =
            vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2'];
        for idx in 12_u8..=96 {
            video_bytes.push(idx);
        }
        must_ok(
            fs::write(
                video_dir.join(format!("{}.mp4", synth.missing_video_md5)),
                &video_bytes,
            ),
            "写入测试视频文件",
        );

        let state = ViewerState::default();

        // 1. 占用 WriteGuard 期间，try_acquire_live_swap_guard 必须立即返回 Ok(None) 让步
        {
            let _wg = must_ok(state.acquire_write_guard(&synth.account_id), "获取排他写守卫");
            let yielded = must_ok(
                state.try_acquire_live_swap_guard(&synth.account_id),
                "忙碌让步不得报错",
            );
            assert!(yielded.is_none(), "ACCOUNT_BUSY 期间必须返回 Ok(None) 让步");
        }

        // 2. 预热 ViewerSession 并签发视频流令牌
        let resolved_video = must_ok(
            resolve_viewer_video_with_paths(
                &paths,
                &state,
                &ResolveViewerVideoInput {
                    md5: Some(synth.missing_video_md5.clone()),
                    timestamp: Some(1_764_317_400),
                },
                false,
            ),
            "签发视频流令牌",
        );
        assert_eq!(resolved_video.status, "stream_ready");
        let Some(stream_url) = resolved_video.stream_url else {
            panic!("预期返回 stream_url");
        };
        let token = stream_url.rsplit('/').next().unwrap_or_default().to_owned();
        assert_eq!(token.len(), 32);
        assert!(state.has_cached_session());

        let range_req = must_ok(
            tauri::http::Request::builder()
                .method("GET")
                .uri(format!("http://chatfolio-media.localhost/video/{token}"))
                .header("Range", "bytes=0-15")
                .body(Vec::new()),
            "构造 Range 请求",
        );
        let initial_resp = handle_video_protocol_request(&state, &range_req);
        assert_eq!(initial_resp.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(initial_resp.body().as_slice(), &video_bytes[0..=15]);

        // 3. 在途只读请求存在时，try_acquire_live_swap_guard 须等待读归零，随后仅关闭会话并保留视频流令牌
        let read_guard = must_ok(state.acquire_read_guard(&synth.account_id), "模拟在途读请求");
        let state_bg = state.clone();
        let acc_bg = synth.account_id.clone();
        let acquired_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let acquired_bg = Arc::clone(&acquired_flag);

        let swap_thread = thread::spawn(move || {
            let guard_opt = must_ok(
                state_bg.try_acquire_live_swap_guard(&acc_bg),
                "排空读后获取 LiveSwapGuard",
            );
            acquired_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            guard_opt
        });

        thread::sleep(Duration::from_millis(60));
        assert!(
            !acquired_flag.load(std::sync::atomic::Ordering::SeqCst),
            "在途读者未归零前不得提前完成切库"
        );
        drop(read_guard);

        let Some(swap_guard) = must_ok(swap_thread.join(), "等待切库线程") else {
            panic!("无写锁竞争时必须成功获取 LiveSwapGuard");
        };
        assert!(acquired_flag.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!state.has_cached_session(), "旧 ViewerSession 连接句柄必须已关闭移除");
        assert!(state.is_account_busy(&synth.account_id));

        // 切库瞬间视频流令牌保留但因账号正处于切库窗口返回 503，而不是 404 销毁令牌
        let during_swap = handle_video_protocol_request(&state, &range_req);
        assert_eq!(during_swap.status(), tauri::http::StatusCode::SERVICE_UNAVAILABLE);

        // 4. 释放 LiveSwapGuard 后，原视频流令牌依然有效并正常继续分片拉流
        drop(swap_guard);
        assert!(!state.is_account_busy(&synth.account_id));
        let after_swap = handle_video_protocol_request(&state, &range_req);
        assert_eq!(after_swap.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(after_swap.body().as_slice(), &video_bytes[0..=15]);
    }
}
