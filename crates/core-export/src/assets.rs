//! 导出媒体资产去重存储（`assets/<sha256>.<ext>`）、路径重叠校验与懒解码调度。

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::{AttachmentCategory, CardCategory, ParsedContent, RichMessageRecord};
use chatfolio_core_media::{
    AccountMediaCache, DecodeOutcome, DetectedImageFormat, EmoticonKeySpec, V2_HEADER_PREFIX,
    V2ImageKeySpec, WXAM_HEADER_PREFIX, WxamDecodeOptions, WxamOutputFormat,
    decode_silk_bytes_to_wav_bytes, decode_wxam_bytes_to_file, decrypt_emoticon_bytes,
    decrypt_v1_xor_bytes, decrypt_v2_bytes, detect_plaintext_image_format,
    find_kvcomm_statistic_files, resolve_and_verify_emoticon_key, resolve_and_verify_v2_key,
    verify_emoticon_key_with_sample, verify_v2_key_with_sample,
};
use sha2::{Digest, Sha256};

use crate::error::ExportError;
use crate::model::{ExportAccountSource, ExportMediaRef, MediaExportOptions};

static ASSET_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_WARNINGS: usize = 64;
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

/// 校验导出目标目录不得与任何受保护目录（微信 `xwechat_files` 源目录或工作区 `accounts/<id>/db`）
/// 相等、被其包含或作为其父目录包含受保护目录。
pub fn validate_export_output_dir(
    output_dir: &Path,
    protected_dirs: &[PathBuf],
) -> Result<PathBuf, ExportError> {
    if output_dir.as_os_str().is_empty() {
        return Err(ExportError::InvalidArgument(
            "导出输出目录不能为空".to_owned(),
        ));
    }

    if let Ok(meta) = fs::symlink_metadata(output_dir)
        && !meta.is_dir()
    {
        return Err(ExportError::InvalidArgument(format!(
            "导出输出路径不是有效目录：{}",
            output_dir.display()
        )));
    }

    let norm_out = normalize_path_for_compare(output_dir);
    for protected in protected_dirs {
        if protected.as_os_str().is_empty() {
            continue;
        }
        let norm_prot = normalize_path_for_compare(protected);
        if paths_overlap(&norm_out, &norm_prot) {
            return Err(ExportError::PathOverlap {
                output_dir: output_dir.to_path_buf(),
                protected_dir: protected.clone(),
                reason: "导出目录严禁与微信源目录或工作区数据库目录重叠或相互包含".to_owned(),
            });
        }
    }

    Ok(norm_out)
}

/// 跨账号、跨会话按内容 `SHA-256` 去重的离线导出媒体资产存储（`<output_dir>/assets/<sha256>.<ext>`）。
#[derive(Debug, Clone)]
pub struct ExportAssetStore {
    assets_dir: PathBuf,
    hash_index: HashMap<String, String>,
    assets_written: usize,
    assets_deduplicated: usize,
    asset_bytes: u64,
}

impl ExportAssetStore {
    /// 创建绑定到 `<output_dir>/assets/` 的内容寻址媒体存储（按需惰性创建目录）。
    #[must_use]
    pub fn new(output_dir: &Path) -> Self {
        Self {
            assets_dir: output_dir.join("assets"),
            hash_index: HashMap::new(),
            assets_written: 0,
            assets_deduplicated: 0,
            asset_bytes: 0,
        }
    }

    /// 返回 `<output_dir>/assets/` 目录路径。
    #[must_use]
    pub fn assets_dir(&self) -> &Path {
        &self.assets_dir
    }

    /// 返回新写入的独立资产文件数。
    #[must_use]
    pub const fn assets_written(&self) -> usize {
        self.assets_written
    }

    /// 返回命中 `SHA-256` 去重的复用次数。
    #[must_use]
    pub const fn assets_deduplicated(&self) -> usize {
        self.assets_deduplicated
    }

    /// 返回累计新写入的资产总字节数。
    #[must_use]
    pub const fn asset_bytes(&self) -> u64 {
        self.asset_bytes
    }

    /// 计算输入字节的小写 `SHA-256` 摘要。
    #[must_use]
    pub fn sha256_hex(bytes: &[u8]) -> String {
        const LUT: &[u8; 16] = b"0123456789abcdef";
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for &b in &digest {
            out.push(char::from(LUT[usize::from(b >> 4)]));
            out.push(char::from(LUT[usize::from(b & 0x0F)]));
        }
        out
    }

    /// 按内容 `SHA-256` 去重并原子写入 `assets/<sha256>.<ext>`，返回 `(相对路径, 是否命中去重)`。
    pub fn store_bytes(&mut self, bytes: &[u8], ext: &str) -> Result<(String, bool), ExportError> {
        if bytes.is_empty() {
            return Err(ExportError::InvalidArgument(
                "不允许写入空媒体字节流".to_owned(),
            ));
        }

        let hash = Self::sha256_hex(bytes);
        if let Some(existing) = self.hash_index.get(&hash) {
            self.assets_deduplicated += 1;
            return Ok((existing.clone(), true));
        }

        let clean_ext = sanitize_ext(ext);
        let file_name = format!("{hash}.{clean_ext}");
        let rel_path = format!("assets/{file_name}");
        let target = self.assets_dir.join(&file_name);

        if fs::metadata(&target).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
            self.hash_index.insert(hash, rel_path.clone());
            self.assets_deduplicated += 1;
            return Ok((rel_path, true));
        }

        write_bytes_atomic(&target, bytes)?;
        self.hash_index.insert(hash, rel_path.clone());
        self.assets_written += 1;
        self.asset_bytes = self
            .asset_bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        Ok((rel_path, false))
    }

    /// 读取本地已解码文件并按内容 `SHA-256` 去重写入 `assets/`。
    pub fn store_file(
        &mut self,
        path: &Path,
        ext_override: Option<&str>,
    ) -> Result<(String, bool), ExportError> {
        let bytes = fs::read(path)
            .map_err(|err| ExportError::io(format!("读取待导出资产 {}", path.display()), &err))?;
        let ext = ext_override
            .or_else(|| path.extension().and_then(|s| s.to_str()))
            .unwrap_or("bin");
        self.store_bytes(&bytes, ext)
    }
}

enum KvcommProbeState {
    Unprobed,
    Missing,
    Found(PathBuf),
}

/// 单账号媒体懒解码与头像解析器（复用 `AccountMediaCache` 并按需从只读源目录懒解码）。
pub struct AccountMediaResolver<'a> {
    source: &'a ExportAccountSource,
    avatar_cache: HashMap<String, Option<String>>,
    verified_v2_key: Option<V2ImageKeySpec>,
    pending_v2_key: Option<V2ImageKeySpec>,
    verified_emoticon_key: Option<EmoticonKeySpec>,
    pending_emoticon_key: Option<EmoticonKeySpec>,
    kvcomm_dir: KvcommProbeState,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub warnings: Vec<String>,
}

impl<'a> AccountMediaResolver<'a> {
    /// 基于账号只读数据源初始化媒体解析器。
    #[must_use]
    pub fn new(source: &'a ExportAccountSource) -> Self {
        let (verified_v2_key, pending_v2_key) = match source.v2_key.as_ref() {
            Some(spec) if spec.is_sample_verified() => (Some(spec.clone()), None),
            Some(spec) => (None, Some(spec.clone())),
            None => (None, None),
        };
        let (verified_emoticon_key, pending_emoticon_key) = match source.emoticon_key.as_ref() {
            Some(spec) if spec.is_sample_verified() => (Some(spec.clone()), None),
            Some(spec) => (None, Some(spec.clone())),
            None => (None, None),
        };
        Self {
            source,
            avatar_cache: HashMap::new(),
            verified_v2_key,
            pending_v2_key,
            verified_emoticon_key,
            pending_emoticon_key,
            kvcomm_dir: KvcommProbeState::Unprobed,
            decoded_media: 0,
            fallback_media: 0,
            missing_media: 0,
            warnings: Vec::new(),
        }
    }

    fn push_warning(&mut self, msg: String) {
        if self.warnings.len() < MAX_WARNINGS && !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }

    fn resolve_kvcomm_dir(&mut self) -> Option<&Path> {
        if matches!(self.kvcomm_dir, KvcommProbeState::Unprobed) {
            self.kvcomm_dir = match find_candidate_kvcomm_dir(self.source.source_account_dir.as_deref()) {
                Some(dir) => KvcommProbeState::Found(dir),
                None => KvcommProbeState::Missing,
            };
        }
        match &self.kvcomm_dir {
            KvcommProbeState::Found(dir) => Some(dir.as_path()),
            KvcommProbeState::Unprobed | KvcommProbeState::Missing => None,
        }
    }

    /// 解析并去重写入发送者头像，返回相对路径 `assets/<sha256>.<ext>`。
    pub fn resolve_sender_avatar(
        &mut self,
        store: &mut ExportAssetStore,
        sender_id: &str,
        include_avatars: bool,
    ) -> Option<String> {
        if !include_avatars || sender_id.trim().is_empty() {
            return None;
        }
        if let Some(cached) = self.avatar_cache.get(sender_id) {
            return cached.clone();
        }

        let resolved = match self.source.db.read_head_image(sender_id) {
            Ok(Some(entry)) if !entry.bytes.is_empty() => {
                if let Some(fmt) = detect_plaintext_image_format(&entry.bytes) {
                    match store.store_bytes(&entry.bytes, fmt.extension()) {
                        Ok((rel, _)) => Some(rel),
                        Err(err) => {
                            self.push_warning(format!("写入头像资产失败（{sender_id}）：{err}"));
                            None
                        }
                    }
                } else {
                    self.push_warning(format!("头像字节缺少合法图像魔数头，已回退首字母占位（{sender_id}）"));
                    None
                }
            }
            Ok(_) => None,
            Err(err) => {
                self.push_warning(format!("读取本地头像库失败（{sender_id}）：{err}"));
                None
            }
        };

        self.avatar_cache
            .insert(sender_id.to_owned(), resolved.clone());
        resolved
    }

    /// 按需解析并导出单条消息关联媒体，并诚实累计 `decoded_media` / `fallback_media` / `missing_media`。
    pub fn resolve_message_media(
        &mut self,
        store: &mut ExportAssetStore,
        rich: &RichMessageRecord,
        options: MediaExportOptions,
    ) -> Option<ExportMediaRef> {
        let media_ref = match &rich.content {
            ParsedContent::Image {
                md5,
                local_file_stem,
                ..
            } => {
                if !options.include_images {
                    return Some(ExportMediaRef::skipped("已关闭图片导出"));
                }
                self.resolve_image(
                    store,
                    &rich.record.session_id,
                    md5.as_deref(),
                    local_file_stem.as_deref(),
                    Some(rich.record.timestamp),
                )
            }
            ParsedContent::Emoji {
                md5,
                local_cache_key,
                ..
            } => {
                if !options.include_emojis {
                    return Some(ExportMediaRef::skipped("已关闭本地表情导出"));
                }
                self.resolve_emoji(
                    store,
                    &rich.record.session_id,
                    md5.as_deref(),
                    local_cache_key.as_deref(),
                    Some(rich.record.timestamp),
                )
            }
            ParsedContent::Card(card) if card.category == CardCategory::Emoji => {
                if !options.include_emojis {
                    return Some(ExportMediaRef::skipped("已关闭本地表情导出"));
                }
                ExportMediaRef::missing("本地未找到该表情的离线缓存文件（绝不联网下载）")
            }
            ParsedContent::Voice { client_msg_id, .. } => {
                if !options.include_voices {
                    return Some(ExportMediaRef::skipped("已关闭语音导出"));
                }
                self.resolve_voice(
                    store,
                    &rich.record.session_id,
                    (rich.record.local_id > 0).then_some(rich.record.local_id),
                    (rich.record.server_id > 0).then_some(rich.record.server_id),
                    client_msg_id.as_deref(),
                )
            }
            ParsedContent::Video { md5, .. } => {
                if !options.include_images {
                    return Some(ExportMediaRef::skipped("已关闭图片/缩略图导出"));
                }
                self.resolve_video_thumbnail(store, md5.as_deref())
            }
            _ => return None,
        };

        match media_ref.status {
            crate::model::ExportMediaStatus::Decoded => self.decoded_media += 1,
            crate::model::ExportMediaStatus::FallbackThumbnail => self.fallback_media += 1,
            crate::model::ExportMediaStatus::Missing => self.missing_media += 1,
            crate::model::ExportMediaStatus::Skipped => {}
        }

        Some(media_ref)
    }

    fn resolve_image(
        &mut self,
        store: &mut ExportAssetStore,
        session_id: &str,
        md5: Option<&str>,
        local_file_stem: Option<&str>,
        timestamp: Option<i64>,
    ) -> ExportMediaRef {
        let (orig_opt, thumb_opt) =
            self.locate_image_candidates(session_id, md5, local_file_stem, timestamp);

        if let Some(orig_path) = orig_opt {
            return self.decode_image_file_for_export(
                store,
                &orig_path,
                thumb_opt.as_deref(),
                false,
            );
        }

        if let Some(thumb_path) = thumb_opt {
            return self.decode_fallback_thumbnail_file(
                store,
                &thumb_path,
                false,
                "本地原图文件缺失或已被微信清理，已回退展示本地缩略图".to_owned(),
            );
        }

        ExportMediaRef::missing("本地未找到该图片的原图与缩略图（绝不联网下载）")
    }

    fn resolve_emoji(
        &mut self,
        store: &mut ExportAssetStore,
        session_id: &str,
        md5: Option<&str>,
        local_cache_key: Option<&str>,
        timestamp: Option<i64>,
    ) -> ExportMediaRef {
        let (orig_opt, thumb_opt) =
            self.locate_emoji_candidates(session_id, md5, local_cache_key, timestamp);

        if let Some(orig_path) = orig_opt {
            return self.decode_image_file_for_export(
                store,
                &orig_path,
                thumb_opt.as_deref(),
                true,
            );
        }

        if let Some(thumb_path) = thumb_opt {
            return self.decode_fallback_thumbnail_file(
                store,
                &thumb_path,
                true,
                "本地表情原图缺失，已回退展示本地缩略图".to_owned(),
            );
        }

        ExportMediaRef::missing("本地未找到该表情的离线缓存文件（纯离线只读，不请求微信 CDN）")
    }

    fn resolve_video_thumbnail(
        &mut self,
        store: &mut ExportAssetStore,
        md5: Option<&str>,
    ) -> ExportMediaRef {
        let Some(clean_md5) = normalize_optional_hex(md5) else {
            return ExportMediaRef::missing("视频消息缺少 MD5，未找到本地缩略图");
        };
        let thumb_path = match self.source.db.probe_local_thumbnail_by_md5(&clean_md5) {
            Ok(p) => p,
            Err(err) => {
                self.push_warning(format!("探测视频缩略图失败（{clean_md5}）：{err}"));
                None
            }
        };
        if let Some(path) = thumb_path {
            return self.decode_fallback_thumbnail_file(
                store,
                &path,
                false,
                "视频文件不直接内嵌播放，已附带本地缩略图".to_owned(),
            );
        }
        ExportMediaRef::missing("本地未找到该视频的缩略图或媒体文件")
    }

    fn resolve_voice(
        &mut self,
        store: &mut ExportAssetStore,
        session_id: &str,
        local_id: Option<i64>,
        server_id: Option<i64>,
        client_msg_id: Option<&str>,
    ) -> ExportMediaRef {
        let silk_bytes = match self.find_voice_silk_bytes(session_id, local_id, server_id, client_msg_id) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return ExportMediaRef::missing(
                    "本地 media_*.db 与语音目录中均未找到该语音 SILK 数据",
                );
            }
            Err(err) => {
                let reason = format!("读取语音 SILK 数据失败：{err}");
                self.push_warning(reason.clone());
                return ExportMediaRef::missing(reason);
            }
        };

        let raw_hash = AccountMediaCache::sha256_hex(&silk_bytes);
        if let Some(hit) = self.source.media_cache.lookup_cached(&raw_hash, "wav") {
            return match store.store_file(&hit, Some("wav")) {
                Ok((rel, _)) => ExportMediaRef::decoded(rel, "audio/wav"),
                Err(err) => {
                    let reason = format!("写入语音 WAV 资产失败：{err}");
                    self.push_warning(reason.clone());
                    ExportMediaRef::missing(reason)
                }
            };
        }

        let wav_bytes_res = if self.source.media_cache.cache_dir().is_dir() {
            match self.source.media_cache.decode_silk_bytes_cached(&silk_bytes) {
                Ok(DecodeOutcome::Decoded { output_path, .. }) => fs::read(&output_path)
                    .map_err(|err| ExportError::io("读取缓存语音 WAV", &err).to_string()),
                Ok(DecodeOutcome::FallbackThumbnail { reason, .. }) => Err(reason),
                Err(err) => Err(err.to_string()),
            }
        } else {
            decode_silk_bytes_to_wav_bytes(&silk_bytes).map_err(|err| err.to_string())
        };

        match wav_bytes_res {
            Ok(wav_bytes) => match store.store_bytes(&wav_bytes, "wav") {
                Ok((rel, _)) => ExportMediaRef::decoded(rel, "audio/wav"),
                Err(err) => {
                    let reason = format!("写入语音 WAV 资产失败：{err}");
                    self.push_warning(reason.clone());
                    ExportMediaRef::missing(reason)
                }
            },
            Err(err) => {
                let reason = format!("语音 SILK 转 WAV 失败：{err}");
                self.push_warning(reason.clone());
                ExportMediaRef::missing(reason)
            }
        }
    }

    fn locate_image_candidates(
        &mut self,
        session_id: &str,
        md5: Option<&str>,
        local_file_stem: Option<&str>,
        timestamp: Option<i64>,
    ) -> (Option<PathBuf>, Option<PathBuf>) {
        let clean_md5 = normalize_optional_hex(md5);
        let clean_stem = normalize_optional_hex(local_file_stem);
        let mut thumb_path: Option<PathBuf> = None;
        let mut original_path: Option<PathBuf> = None;

        if let Some(md5_hex) = clean_md5.as_deref() {
            if let Ok(hardlinks) = self.source.db.resolve_hardlinks_by_md5(md5_hex) {
                for att in &hardlinks {
                    if !att.exists_locally {
                        continue;
                    }
                    let Some(path) = att.resolved_path.as_ref() else {
                        continue;
                    };
                    if is_thumbnail_filename(&att.file_name) {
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
            if thumb_path.is_none()
                && let Ok(probed) = self.source.db.probe_local_thumbnail_by_md5(md5_hex)
            {
                thumb_path = probed;
            }
        }

        if original_path.is_none() || thumb_path.is_none() {
            let mut stems: Vec<&str> = Vec::with_capacity(2);
            if let Some(s) = clean_stem.as_deref() {
                stems.push(s);
            }
            if let Some(m) = clean_md5.as_deref()
                && !stems.contains(&m)
            {
                stems.push(m);
            }
            for stem in stems {
                if original_path.is_some() && thumb_path.is_some() {
                    break;
                }
                if let Ok((probed_orig, probed_thumb)) = self
                    .source
                    .db
                    .probe_image_candidates_by_packed_stem(session_id, timestamp, stem)
                {
                    if original_path.is_none() {
                        original_path = probed_orig;
                    }
                    if thumb_path.is_none() {
                        thumb_path = probed_thumb;
                    }
                }
            }
        }

        (original_path, thumb_path)
    }

    fn locate_emoji_candidates(
        &mut self,
        _session_id: &str,
        md5: Option<&str>,
        local_cache_key: Option<&str>,
        timestamp: Option<i64>,
    ) -> (Option<PathBuf>, Option<PathBuf>) {
        let clean_md5 = normalize_optional_hex(md5);
        let clean_key = normalize_optional_hex(local_cache_key);
        let mut thumb_path: Option<PathBuf> = None;
        let mut original_path: Option<PathBuf> = None;

        if let Some(md5_hex) = clean_md5.as_deref() {
            if let Ok(hardlinks) = self.source.db.resolve_hardlinks_by_md5(md5_hex) {
                for att in &hardlinks {
                    if !att.exists_locally {
                        continue;
                    }
                    let Some(path) = att.resolved_path.as_ref() else {
                        continue;
                    };
                    if is_thumbnail_filename(&att.file_name) {
                        if thumb_path.is_none() {
                            thumb_path = Some(path.clone());
                        }
                    } else if original_path.is_none() {
                        original_path = Some(path.clone());
                    }
                }
            }
            if thumb_path.is_none()
                && let Ok(probed) = self.source.db.probe_local_thumbnail_by_md5(md5_hex)
            {
                thumb_path = probed;
            }
        }

        if (original_path.is_none() || thumb_path.is_none())
            && let Some(source_root) = self.source.source_account_dir.as_deref()
        {
            let mut keys: Vec<&str> = Vec::with_capacity(2);
            if let Some(m) = clean_md5.as_deref() {
                keys.push(m);
            }
            if let Some(k) = clean_key.as_deref()
                && !keys.contains(&k)
            {
                keys.push(k);
            }
            for key in keys {
                if original_path.is_some() && thumb_path.is_some() {
                    break;
                }
                let (probed_orig, probed_thumb) =
                    probe_local_emoji_candidates(source_root, key, timestamp);
                if original_path.is_none() {
                    original_path = probed_orig;
                }
                if thumb_path.is_none() {
                    thumb_path = probed_thumb;
                }
            }
        }

        (original_path, thumb_path)
    }

    fn decode_image_file_for_export(
        &mut self,
        store: &mut ExportAssetStore,
        target_path: &Path,
        fallback_thumb: Option<&Path>,
        is_emoji: bool,
    ) -> ExportMediaRef {
        if !target_path.is_file() {
            let reason = format!(
                "本地媒体文件不存在或已被微信清理：{}",
                target_path
                    .file_name()
                    .map_or_else(|| "unknown".to_owned(), |n| n.to_string_lossy().into_owned())
            );
            return match fallback_thumb {
                Some(thumb) => {
                    self.decode_fallback_thumbnail_file(store, thumb, is_emoji, reason)
                }
                None => ExportMediaRef::fallback(None, None, reason),
            };
        }

        let raw = match fs::read(target_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let reason = format!("只读读取本地媒体文件失败：{err}");
                self.push_warning(reason.clone());
                return match fallback_thumb {
                    Some(thumb) => {
                        self.decode_fallback_thumbnail_file(store, thumb, is_emoji, reason)
                    }
                    None => ExportMediaRef::fallback(None, None, reason),
                };
            }
        };

        let wxam_opts = WxamDecodeOptions {
            ffmpeg_path: self.source.ffmpeg_path.clone(),
            thumbnail_path: fallback_thumb.map(Path::to_path_buf),
            output_format: WxamOutputFormat::Jpeg,
        };

        match self.decode_and_store_image_bytes(store, &raw, is_emoji, &wxam_opts) {
            Ok((rel, mime)) => ExportMediaRef::decoded(rel, mime),
            Err(DecodeOrFallback::Fallback {
                thumbnail_path,
                reason,
            }) => {
                if let Some(thumb) = thumbnail_path.as_deref().map(Path::new).or(fallback_thumb) {
                    self.decode_fallback_thumbnail_file(store, thumb, is_emoji, reason)
                } else {
                    ExportMediaRef::fallback(None, None, reason)
                }
            }
            Err(DecodeOrFallback::Error(err)) => {
                self.push_warning(err.clone());
                if let Some(thumb) = fallback_thumb {
                    self.decode_fallback_thumbnail_file(
                        store,
                        thumb,
                        is_emoji,
                        format!("原图解码失败（{err}），已回退本地缩略图"),
                    )
                } else {
                    ExportMediaRef::fallback(None, None, err)
                }
            }
        }
    }

    fn decode_fallback_thumbnail_file(
        &mut self,
        store: &mut ExportAssetStore,
        thumb_path: &Path,
        is_emoji: bool,
        reason: String,
    ) -> ExportMediaRef {
        if !thumb_path.is_file() {
            return ExportMediaRef::fallback(None, None, reason);
        }
        let Ok(raw) = fs::read(thumb_path) else {
            return ExportMediaRef::fallback(None, None, reason);
        };
        let no_recurse_opts = WxamDecodeOptions {
            ffmpeg_path: self.source.ffmpeg_path.clone(),
            thumbnail_path: None,
            output_format: WxamOutputFormat::Jpeg,
        };

        match self.decode_and_store_image_bytes(store, &raw, is_emoji, &no_recurse_opts) {
            Ok((rel, mime)) => ExportMediaRef::fallback(Some(rel), Some(mime), reason),
            Err(_) => ExportMediaRef::fallback(None, None, reason),
        }
    }

    fn decode_and_store_image_bytes(
        &mut self,
        store: &mut ExportAssetStore,
        raw: &[u8],
        is_emoji: bool,
        wxam_opts: &WxamDecodeOptions,
    ) -> Result<(String, String), DecodeOrFallback> {
        let raw_hash = AccountMediaCache::sha256_hex(raw);
        if let Some((cached_path, ext)) =
            lookup_cached_image_path(&self.source.media_cache, &raw_hash, wxam_opts)
        {
            let (rel, _) = store
                .store_file(&cached_path, Some(ext))
                .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
            return Ok((rel, mime_for_ext(ext).to_owned()));
        }

        let v2_key = if raw.starts_with(V2_HEADER_PREFIX) {
            self.ensure_verified_v2_key(raw)
        } else {
            self.verified_v2_key.clone()
        };

        let emoticon_key = if is_emoji
            && !raw.starts_with(V2_HEADER_PREFIX)
            && detect_plaintext_image_format(raw).is_none()
            && !raw.is_empty()
            && raw.len().is_multiple_of(16)
        {
            self.ensure_verified_emoticon_key(raw)
        } else {
            self.verified_emoticon_key.clone()
        };

        if self.source.media_cache.cache_dir().is_dir() {
            let outcome = if is_emoji {
                self.source.media_cache.decode_emoji_bytes_cached(
                    raw,
                    v2_key.as_ref(),
                    emoticon_key.as_ref(),
                    wxam_opts,
                )
            } else {
                self.source
                    .media_cache
                    .decode_image_bytes_cached(raw, v2_key.as_ref(), wxam_opts)
            };

            return match outcome {
                Ok(DecodeOutcome::Decoded { output_path, .. }) => {
                    let path = Path::new(&output_path);
                    let ext = path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("jpg");
                    let (rel, _) = store
                        .store_file(path, Some(ext))
                        .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
                    Ok((rel, mime_for_ext(ext).to_owned()))
                }
                Ok(DecodeOutcome::FallbackThumbnail {
                    thumbnail_path,
                    reason,
                }) => Err(DecodeOrFallback::Fallback {
                    thumbnail_path,
                    reason,
                }),
                Err(err) => Err(DecodeOrFallback::Error(err.to_string())),
            };
        }

        decode_in_memory_and_store(
            store,
            raw,
            is_emoji,
            v2_key.as_ref(),
            emoticon_key.as_ref(),
            wxam_opts,
        )
    }

    fn ensure_verified_v2_key(&mut self, sample: &[u8]) -> Option<V2ImageKeySpec> {
        if let Some(spec) = &self.verified_v2_key {
            return Some(spec.clone());
        }
        if let Some(mut pending) = self.pending_v2_key.take() {
            if verify_v2_key_with_sample(&mut pending, sample).is_ok() {
                self.verified_v2_key = Some(pending.clone());
                return Some(pending);
            }
            self.pending_v2_key = Some(pending);
        }
        let wxid = self.source.wxid.clone();
        let kvcomm = self.resolve_kvcomm_dir().map(Path::to_path_buf);
        if let Ok(verified) = resolve_and_verify_v2_key(kvcomm.as_deref(), Some(&wxid), None, sample)
        {
            self.verified_v2_key = Some(verified.clone());
            return Some(verified);
        }
        None
    }

    fn ensure_verified_emoticon_key(&mut self, sample: &[u8]) -> Option<EmoticonKeySpec> {
        if let Some(spec) = &self.verified_emoticon_key {
            return Some(spec.clone());
        }
        if let Some(mut pending) = self.pending_emoticon_key.take() {
            if verify_emoticon_key_with_sample(&mut pending, sample).is_ok() {
                self.verified_emoticon_key = Some(pending.clone());
                return Some(pending);
            }
            self.pending_emoticon_key = Some(pending);
        }
        let wxid = self.source.wxid.clone();
        let kvcomm = self.resolve_kvcomm_dir().map(Path::to_path_buf);
        if let Ok(verified) = resolve_and_verify_emoticon_key(kvcomm.as_deref(), Some(&wxid), sample)
        {
            self.verified_emoticon_key = Some(verified.clone());
            return Some(verified);
        }
        None
    }

    fn find_voice_silk_bytes(
        &self,
        session_id: &str,
        local_id: Option<i64>,
        server_id: Option<i64>,
        client_msg_id: Option<&str>,
    ) -> Result<Option<Vec<u8>>, ExportError> {
        if let Some(blob) = self
            .source
            .db
            .read_voice_silk_blob(Some(session_id), local_id, server_id)?
        {
            return Ok(Some(blob));
        }
        if server_id.is_some()
            && local_id.is_some()
            && let Some(blob) =
                self.source
                    .db
                    .read_voice_silk_blob(Some(session_id), None, server_id)?
        {
            return Ok(Some(blob));
        }
        if local_id.is_some()
            && server_id.is_some()
            && let Some(blob) =
                self.source
                    .db
                    .read_voice_silk_blob(Some(session_id), local_id, None)?
        {
            return Ok(Some(blob));
        }
        if server_id.is_some()
            && let Some(blob) = self.source.db.read_voice_silk_blob(None, None, server_id)?
        {
            return Ok(Some(blob));
        }

        if let Some(cid) = client_msg_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && let Some(att) = self.source.db.resolve_hardlink_by_md5(cid)?
            && att.exists_locally
            && let Some(path) = att.resolved_path.as_deref()
            && path.is_file()
        {
            let bytes = fs::read(path)
                .map_err(|err| ExportError::io("读取本地语音文件", &err))?;
            if !bytes.is_empty() {
                return Ok(Some(bytes));
            }
        }

        if let Some(source_root) = self.source.source_account_dir.as_deref()
            && let Some(voice_path) =
                probe_local_voice_file(source_root, local_id, server_id, client_msg_id)
        {
            let bytes = fs::read(&voice_path)
                .map_err(|err| ExportError::io("读取本地语音文件", &err))?;
            if !bytes.is_empty() {
                return Ok(Some(bytes));
            }
        }

        Ok(None)
    }
}

fn decode_in_memory_and_store(
    store: &mut ExportAssetStore,
    raw: &[u8],
    is_emoji: bool,
    v2_key: Option<&V2ImageKeySpec>,
    emoticon_key: Option<&EmoticonKeySpec>,
    wxam_opts: &WxamDecodeOptions,
) -> Result<(String, String), DecodeOrFallback> {
    if raw.starts_with(WXAM_HEADER_PREFIX) {
        return decode_wxam_into_store(store, raw, wxam_opts);
    }

    if is_emoji
        && let Some(fmt) = detect_plaintext_image_format(raw)
        && fmt != DetectedImageFormat::Wxam
    {
        let ext = fmt.extension();
        let (rel, _) = store
            .store_bytes(raw, ext)
            .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
        return Ok((rel, mime_for_ext(ext).to_owned()));
    }

    let (plain, fallback_ext): (Vec<u8>, Option<&'static str>) =
        if raw.starts_with(V2_HEADER_PREFIX) {
            let Some(key) = v2_key else {
                return Err(DecodeOrFallback::Error(
                    "动态 V2 图片缺少已校验的密钥".to_owned(),
                ));
            };
            let plain = decrypt_v2_bytes(raw, key)
                .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
            let ext =
                detect_plaintext_image_format(&plain).map_or("bin", DetectedImageFormat::extension);
            (plain, Some(ext))
        } else if is_emoji {
            if let Some(key) = emoticon_key
                && let Ok(plain) = decrypt_emoticon_bytes(raw, key)
            {
                let ext =
                    detect_plaintext_image_format(&plain).map(DetectedImageFormat::extension);
                (plain, ext)
            } else {
                let (plain, probe) = decrypt_v1_xor_bytes(raw)
                    .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
                (plain, Some(probe.format.extension()))
            }
        } else {
            let (plain, probe) = decrypt_v1_xor_bytes(raw)
                .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
            (plain, Some(probe.format.extension()))
        };

    if plain.starts_with(WXAM_HEADER_PREFIX) {
        return decode_wxam_into_store(store, &plain, wxam_opts);
    }

    let ext = detect_plaintext_image_format(&plain)
        .map(DetectedImageFormat::extension)
        .or(fallback_ext)
        .ok_or_else(|| DecodeOrFallback::Error("解密后媒体未命中有效图像魔数头".to_owned()))?;
    let (rel, _) = store
        .store_bytes(&plain, ext)
        .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
    Ok((rel, mime_for_ext(ext).to_owned()))
}

enum DecodeOrFallback {
    Fallback {
        thumbnail_path: Option<String>,
        reason: String,
    },
    Error(String),
}

fn decode_wxam_into_store(
    store: &mut ExportAssetStore,
    wxam_bytes: &[u8],
    wxam_opts: &WxamDecodeOptions,
) -> Result<(String, String), DecodeOrFallback> {
    let ext = wxam_opts.output_format.extension();
    let seq = ASSET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_out = store
        .assets_dir()
        .join(format!(".wxam_export_{pid}_{seq}.{ext}"));

    let outcome = decode_wxam_bytes_to_file(wxam_bytes, &tmp_out, wxam_opts)
        .map_err(|err| DecodeOrFallback::Error(err.to_string()))?;

    match outcome {
        DecodeOutcome::Decoded { .. } => {
            let store_res = store.store_file(&tmp_out, Some(ext));
            let _ = fs::remove_file(&tmp_out);
            let (rel, _) = store_res.map_err(|err| DecodeOrFallback::Error(err.to_string()))?;
            Ok((rel, mime_for_ext(ext).to_owned()))
        }
        DecodeOutcome::FallbackThumbnail {
            thumbnail_path,
            reason,
        } => {
            let _ = fs::remove_file(&tmp_out);
            Err(DecodeOrFallback::Fallback {
                thumbnail_path,
                reason,
            })
        }
    }
}

fn lookup_cached_image_path(
    cache: &AccountMediaCache,
    raw_hash: &str,
    wxam_opts: &WxamDecodeOptions,
) -> Option<(PathBuf, &'static str)> {
    let wxam_ext = wxam_opts.output_format.extension();
    if let Some(hit) = cache.lookup_cached(raw_hash, wxam_ext) {
        return Some((hit, wxam_ext));
    }
    for ext in ["jpg", "png", "gif", "webp", "bmp"] {
        if let Some(hit) = cache.lookup_cached(raw_hash, ext) {
            return Some((hit, ext));
        }
    }
    None
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

fn sanitize_ext(ext: &str) -> String {
    let clean: String = ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if clean.is_empty() {
        "bin".to_owned()
    } else {
        clean
    }
}

fn normalize_optional_hex(raw: Option<&str>) -> Option<String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty())?;
    let lower = trimmed.to_ascii_lowercase();
    if lower.len() <= 64 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(lower)
    } else {
        None
    }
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

fn find_candidate_kvcomm_dir(source_account_dir: Option<&Path>) -> Option<PathBuf> {
    let src = source_account_dir?;
    let mut candidates = vec![
        src.join("kvcomm"),
        src.join("net").join("kvcomm"),
        src.join("net_1").join("kvcomm"),
        src.to_path_buf(),
    ];
    if let Some(parent) = src.parent() {
        candidates.push(parent.join("kvcomm"));
        candidates.push(parent.join("all_users").join("kvcomm"));
    }

    let mut seen = HashSet::new();
    candidates.into_iter().find(|cand| {
        seen.insert(cand.clone())
            && cand.is_dir()
            && find_kvcomm_statistic_files(cand).is_ok_and(|files| !files.is_empty())
    })
}

fn verify_existing_file_within_root(canonical_root: &Path, candidate: &Path) -> Option<PathBuf> {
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
                if let Some(verified) = verify_existing_file_within_root(canonical_root, &candidate)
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
    if let Some(ts) = timestamp {
        let ym = crate::model::year_month_from_timestamp(ts);
        if ym != "unknown-date" {
            ordered_months.push(ym);
        }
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

fn probe_local_emoji_candidates(
    source_root: &Path,
    md5: &str,
    timestamp: Option<i64>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let Some(clean_md5) = normalize_optional_hex(Some(md5)) else {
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
        let dir = join_rel_subpath(&canonical_root, rel_dir);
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

pub(crate) fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| ExportError::io(format!("创建导出目录 {}", parent.display()), &err))?;

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    let mut tmp_pair = None;
    for _ in 0..64_u8 {
        let seq = ASSET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => {
                tmp_pair = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(ExportError::io(
                    format!("排他创建临时文件 {}", candidate.display()),
                    &err,
                ));
            }
        }
    }

    let Some((tmp_path, mut tmp_file)) = tmp_pair else {
        return Err(ExportError::Io {
            context: format!("排他创建临时文件 {}", target.display()),
            message: "重试分配唯一临时文件名次数耗尽".to_owned(),
        });
    };

    if let Err(err) = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(ExportError::io(
            format!("写入临时文件 {}", tmp_path.display()),
            &err,
        ));
    }
    drop(tmp_file);

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ExportError::io(
            format!("原子重命名至 {}", target.display()),
            &err,
        ));
    }

    Ok(())
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = fs::canonicalize(parent)
        {
            let mut out = strip_win_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return lexical_clean_path(&out);
        }
        cur = parent;
    }

    lexical_clean_path(&abs)
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn lexical_clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a_low = PathBuf::from(a.to_string_lossy().to_ascii_lowercase());
        let b_low = PathBuf::from(b.to_string_lossy().to_ascii_lowercase());
        a_low == b_low || a_low.starts_with(&b_low) || b_low.starts_with(&a_low)
    }
    #[cfg(not(windows))]
    {
        a == b || a.starts_with(b) || b.starts_with(a)
    }
}
