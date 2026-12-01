//! 账号隔离媒体缓存（`accounts/<account_id>/media-cache/`），支持内容 `SHA-256` 去重与原子写入。

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::emoji::{EmoticonKeySpec, decrypt_emoticon_bytes};
use crate::error::MediaError;
use crate::image::{
    DetectedImageFormat, V2ImageKeySpec, decrypt_v1_xor_bytes, decrypt_v2_bytes,
    detect_plaintext_image_format,
};
use crate::silk::decode_silk_bytes_to_wav_bytes;
use crate::wxam::{WxamDecodeOptions, decode_wxam_bytes_to_file};
use crate::{DecodeOutcome, MediaKind, V2_HEADER_PREFIX, WXAM_HEADER_PREFIX};

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 账号媒体缓存目录（`accounts/<account_id>/media-cache/`）只读分类统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCacheStats {
    /// 所属账号标识。
    pub account_id: String,
    /// 顶层常规缓存文件总数。
    pub total_files: usize,
    /// 顶层常规缓存文件总字节数。
    pub total_bytes: u64,
    /// 图片文件数（`jpg`/`png`/`gif`/`webp`/`bmp`）。
    pub image_files: usize,
    /// 图片文件总字节数。
    pub image_bytes: u64,
    /// 语音文件数（`wav`）。
    pub audio_files: usize,
    /// 语音文件总字节数。
    pub audio_bytes: u64,
    /// 其它文件数（含 `*.tmp` 临时残余文件与未知扩展名文件）。
    pub other_files: usize,
    /// 其它文件总字节数。
    pub other_bytes: u64,
    /// 最早修改时间（Unix 秒级时间戳）。
    pub oldest_modified_unix: Option<u64>,
    /// 最近修改时间（Unix 秒级时间戳）。
    pub newest_modified_unix: Option<u64>,
}

impl MediaCacheStats {
    fn empty(account_id: &str) -> Self {
        Self {
            account_id: account_id.to_owned(),
            total_files: 0,
            total_bytes: 0,
            image_files: 0,
            image_bytes: 0,
            audio_files: 0,
            audio_bytes: 0,
            other_files: 0,
            other_bytes: 0,
            oldest_modified_unix: None,
            newest_modified_unix: None,
        }
    }
}

/// 账号媒体缓存清理作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaCacheCleanScope {
    /// 清理顶层全部常规缓存文件。
    All,
    /// 仅清理图片文件（`jpg`/`png`/`gif`/`webp`/`bmp`）。
    ImagesOnly,
    /// 仅清理语音文件（`wav`）。
    AudioOnly,
    /// 仅清理临时文件（`*.tmp`）。
    TempFilesOnly,
}

/// 账号媒体缓存安全清理参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCacheCleanOptions {
    /// 目标清理范围。
    pub scope: MediaCacheCleanScope,
    /// 可选仅清理修改时间不晚于 `N` 天前的文件；`None` 表示不按时间过滤。
    pub older_than_days: Option<u32>,
    /// 为 `true` 时仅预演统计待删除文件与字节数，不执行实际删除。
    pub dry_run: bool,
}

/// 账号媒体缓存清理报告。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCacheCleanReport {
    /// 实际删除（或 `dry_run` 预演命中）的文件数。
    pub deleted_files: usize,
    /// 实际释放（或 `dry_run` 预演可释放）的字节数。
    pub freed_bytes: u64,
    /// 因属于符号链接、重解析点、子目录或越界路径而被安全跳过的条目数。
    pub skipped_files: usize,
    /// 清理后（或 `dry_run` 预演保留后）仍留在缓存目录中的常规文件数。
    pub remaining_files: usize,
    /// 清理后（或 `dry_run` 预演保留后）仍留在缓存目录中的常规文件总字节数。
    pub remaining_bytes: u64,
}

/// 账号隔离的本地媒体解码缓存管理器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountMediaCache {
    account_id: String,
    cache_dir: PathBuf,
}

impl AccountMediaCache {
    /// 在 `<workspace_root>/accounts/<account_id>/media-cache/` 初始化账号媒体缓存。
    pub fn open(workspace_root: impl AsRef<Path>, account_id: &str) -> Result<Self, MediaError> {
        let manager = Self::open_existing(workspace_root, account_id)?;
        fs::create_dir_all(&manager.cache_dir).map_err(|err| {
            MediaError::io(
                format!("创建账号缓存目录 {}", manager.cache_dir.display()),
                &err,
            )
        })?;
        Ok(manager)
    }

    /// 绑定 `<workspace_root>/accounts/<account_id>/media-cache/` 路径但不创建目录，
    /// 供只读统计与安全清理复用。
    pub fn open_existing(
        workspace_root: impl AsRef<Path>,
        account_id: &str,
    ) -> Result<Self, MediaError> {
        validate_account_id(account_id)?;
        let cache_dir = workspace_root
            .as_ref()
            .join("accounts")
            .join(account_id)
            .join("media-cache");
        Ok(Self {
            account_id: account_id.to_owned(),
            cache_dir,
        })
    }

    /// 只读统计指定工作区与账号下的媒体缓存占用；若 `media-cache/` 不存在则安全返回全 0 且不创建目录。
    pub fn inspect_stats_in_workspace(
        workspace_root: impl AsRef<Path>,
        account_id: &str,
    ) -> Result<MediaCacheStats, MediaError> {
        Self::open_existing(workspace_root, account_id)?.inspect_stats()
    }

    /// 在指定工作区与账号下安全清理媒体缓存；若 `media-cache/` 不存在则返回全 0 报告且不创建目录。
    pub fn clean_cache_in_workspace(
        workspace_root: impl AsRef<Path>,
        account_id: &str,
        options: &MediaCacheCleanOptions,
    ) -> Result<MediaCacheCleanReport, MediaError> {
        Self::open_existing(workspace_root, account_id)?.clean_cache(options)
    }

    /// 返回当前账号标识。
    #[must_use]
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// 返回账号隔离缓存目录路径。
    #[must_use]
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// 计算输入原始媒体字节的小写 `SHA-256` 摘要，用作内容去重键。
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

    /// 根据内容哈希与目标扩展名生成确定性缓存路径。
    #[must_use]
    pub fn cached_path_for_hash(&self, content_sha256: &str, ext: &str) -> PathBuf {
        self.cache_dir.join(format!("{content_sha256}.{ext}"))
    }

    /// 查询内容哈希对应的缓存文件是否已存在且非空。
    #[must_use]
    pub fn lookup_cached(&self, content_sha256: &str, ext: &str) -> Option<PathBuf> {
        let candidate = self.cached_path_for_hash(content_sha256, ext);
        if fs::metadata(&candidate).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
            Some(candidate)
        } else {
            None
        }
    }

    /// 按需懒解码内存 `SILK v3` 语音 BLOB（如来自 `media_*.db`）并按内容 `SHA-256` 去重缓存。
    pub fn decode_silk_bytes_cached(&self, silk_bytes: &[u8]) -> Result<DecodeOutcome, MediaError> {
        let hash = Self::sha256_hex(silk_bytes);
        if let Some(hit) = self.lookup_cached(&hash, "wav") {
            return Ok(DecodeOutcome::Decoded {
                kind: MediaKind::SilkVoice,
                output_path: hit.to_string_lossy().into_owned(),
            });
        }

        let wav = decode_silk_bytes_to_wav_bytes(silk_bytes)?;
        let target = self.cached_path_for_hash(&hash, "wav");
        write_bytes_atomic(&target, &wav)?;
        Ok(DecodeOutcome::Decoded {
            kind: MediaKind::SilkVoice,
            output_path: target.to_string_lossy().into_owned(),
        })
    }

    /// 按需懒解码本地 `SILK v3` 文件并去重缓存；源文件缺失时诚实降级返回 `FallbackThumbnail`。
    pub fn decode_silk_file_cached(&self, input: &Path) -> Result<DecodeOutcome, MediaError> {
        if !input.is_file() {
            return Ok(DecodeOutcome::FallbackThumbnail {
                thumbnail_path: None,
                reason: format!("语音源文件不存在或已被微信清理：{}", input.display()),
            });
        }
        let silk_bytes = fs::read(input)
            .map_err(|err| MediaError::io(format!("读取 SILK 文件 {}", input.display()), &err))?;
        self.decode_silk_bytes_cached(&silk_bytes)
    }

    /// 按需懒解码本地图片文件（自动区分 `V1` XOR / 动态 `V2` / `WxAM`），
    /// 命中内容哈希缓存直接复用，源目录严格只读。
    pub fn decode_image_file_cached(
        &self,
        input: &Path,
        v2_key: Option<&V2ImageKeySpec>,
        wxam_options: &WxamDecodeOptions,
    ) -> Result<DecodeOutcome, MediaError> {
        if !input.is_file() {
            return Ok(DecodeOutcome::FallbackThumbnail {
                thumbnail_path: wxam_options
                    .thumbnail_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                reason: format!("图片源文件不存在或已被微信清理：{}", input.display()),
            });
        }

        let raw = fs::read(input)
            .map_err(|err| MediaError::io(format!("只读读取图片文件 {}", input.display()), &err))?;
        self.decode_image_bytes_cached(&raw, v2_key, wxam_options)
    }

    /// 按需懒解码内存图片容器字节并按内容 `SHA-256` 去重缓存。
    pub fn decode_image_bytes_cached(
        &self,
        raw: &[u8],
        v2_key: Option<&V2ImageKeySpec>,
        wxam_options: &WxamDecodeOptions,
    ) -> Result<DecodeOutcome, MediaError> {
        let hash = Self::sha256_hex(raw);

        if raw.starts_with(WXAM_HEADER_PREFIX) {
            return self.decode_wxam_cached_with_fallback(&hash, raw, wxam_options);
        }

        let (kind, plain, ext) = if raw.starts_with(V2_HEADER_PREFIX) {
            if wxam_options.animated_output_format.is_some() {
                for candidate_ext in ["webp", "gif", "jpg", "png", "bmp"] {
                    if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                        return Ok(DecodeOutcome::Decoded {
                            kind: MediaKind::V2AesImage,
                            output_path: hit.to_string_lossy().into_owned(),
                        });
                    }
                }
            } else {
                for candidate_ext in ["jpg", "png", "gif", "webp", "bmp"] {
                    if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                        return Ok(DecodeOutcome::Decoded {
                            kind: MediaKind::V2AesImage,
                            output_path: hit.to_string_lossy().into_owned(),
                        });
                    }
                }
            }
            let key = v2_key.ok_or_else(|| {
                MediaError::MissingV2Key("动态 V2 图片缺少已校验的密钥".to_owned())
            })?;
            let plain = decrypt_v2_bytes(raw, key)?;
            let fmt = detect_plaintext_image_format(&plain);
            let ext = fmt.map_or("bin", DetectedImageFormat::extension);
            (MediaKind::V2AesImage, plain, ext)
        } else {
            if wxam_options.animated_output_format.is_some() {
                for candidate_ext in ["webp", "gif", "jpg", "png", "bmp"] {
                    if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                        return Ok(DecodeOutcome::Decoded {
                            kind: MediaKind::LegacyXorImage,
                            output_path: hit.to_string_lossy().into_owned(),
                        });
                    }
                }
            } else {
                for candidate_ext in ["jpg", "png", "gif", "webp", "bmp"] {
                    if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                        return Ok(DecodeOutcome::Decoded {
                            kind: MediaKind::LegacyXorImage,
                            output_path: hit.to_string_lossy().into_owned(),
                        });
                    }
                }
            }
            let (plain, probe) = decrypt_v1_xor_bytes(raw)?;
            (MediaKind::LegacyXorImage, plain, probe.format.extension())
        };

        if plain.starts_with(WXAM_HEADER_PREFIX) {
            return self.decode_wxam_cached_with_fallback(&hash, &plain, wxam_options);
        }

        let target = self.cached_path_for_hash(&hash, ext);
        if self.lookup_cached(&hash, ext).is_none() {
            write_bytes_atomic(&target, &plain)?;
        }
        Ok(DecodeOutcome::Decoded {
            kind,
            output_path: target.to_string_lossy().into_owned(),
        })
    }

    /// 按需懒解码内存自定义表情字节并按内容 `SHA-256` 分层去重缓存：
    /// 1. 复用既有 `media-cache/` 缓存；
    /// 2. 明文图像魔数（非 `WxAM`）直接原子落盘；
    /// 3. `wxgf` 交由 `WxAM` 拆包解帧或降级缩略图；
    /// 4. 动态 `V2` 容器解密（含内嵌 `wxgf`）；
    /// 5. 微信 4.x `AES-128-CBC` 表情解密（若提供已验真 `emoticon_key`，含内嵌 `wxgf`）；
    /// 6. `V1` XOR 探测解密（含内嵌 `wxgf`）。
    pub fn decode_emoji_bytes_cached(
        &self,
        raw: &[u8],
        v2_key: Option<&V2ImageKeySpec>,
        emoticon_key: Option<&EmoticonKeySpec>,
        wxam_options: &WxamDecodeOptions,
    ) -> Result<DecodeOutcome, MediaError> {
        let hash = Self::sha256_hex(raw);

        if raw.starts_with(WXAM_HEADER_PREFIX) {
            let effective_fmt =
                crate::wxam::effective_wxam_output_format(raw, wxam_options);
            let wxam_ext = effective_fmt.extension();
            if let Some(hit) = self.lookup_cached(&hash, wxam_ext) {
                return Ok(DecodeOutcome::Decoded {
                    kind: MediaKind::WxamHevcImage,
                    output_path: hit.to_string_lossy().into_owned(),
                });
            }
            if effective_fmt == crate::wxam::WxamOutputFormat::Webp
                && let Some(hit) = self.lookup_cached(&hash, "gif")
            {
                return Ok(DecodeOutcome::Decoded {
                    kind: MediaKind::WxamHevcImage,
                    output_path: hit.to_string_lossy().into_owned(),
                });
            }
        } else {
            let hit_kind = if raw.starts_with(V2_HEADER_PREFIX) {
                MediaKind::V2AesImage
            } else {
                MediaKind::LegacyXorImage
            };
            let order: &[&str] = if wxam_options.animated_output_format.is_some() {
                &["webp", "gif", "jpg", "png", "bmp"]
            } else {
                &["jpg", "png", "gif", "webp", "bmp"]
            };
            for candidate_ext in order {
                if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                    return Ok(DecodeOutcome::Decoded {
                        kind: hit_kind,
                        output_path: hit.to_string_lossy().into_owned(),
                    });
                }
            }
        }

        if let Some(fmt) = detect_plaintext_image_format(raw)
            && fmt != DetectedImageFormat::Wxam
        {
            let target = self.cached_path_for_hash(&hash, fmt.extension());
            write_bytes_atomic(&target, raw)?;
            return Ok(DecodeOutcome::Decoded {
                kind: MediaKind::LegacyXorImage,
                output_path: target.to_string_lossy().into_owned(),
            });
        }

        if raw.starts_with(WXAM_HEADER_PREFIX) {
            return self.decode_wxam_cached_with_fallback(&hash, raw, wxam_options);
        }

        if raw.starts_with(V2_HEADER_PREFIX) {
            let key = v2_key.ok_or_else(|| {
                MediaError::MissingV2Key("动态 V2 表情缺少已校验的密钥".to_owned())
            })?;
            let plain = decrypt_v2_bytes(raw, key)?;
            return self.finalize_decoded_image_bytes(
                &hash,
                &plain,
                MediaKind::V2AesImage,
                wxam_options,
            );
        }

        let mut cbc_err = None;
        if let Some(key) = emoticon_key {
            match decrypt_emoticon_bytes(raw, key) {
                Ok(plain) => {
                    return self.finalize_decoded_image_bytes(
                        &hash,
                        &plain,
                        MediaKind::LegacyXorImage,
                        wxam_options,
                    );
                }
                Err(err) => cbc_err = Some(err),
            }
        }

        match decrypt_v1_xor_bytes(raw) {
            Ok((plain, _probe)) => self.finalize_decoded_image_bytes(
                &hash,
                &plain,
                MediaKind::LegacyXorImage,
                wxam_options,
            ),
            Err(v1_err) => Err(cbc_err.unwrap_or(v1_err)),
        }
    }

    fn finalize_decoded_image_bytes(
        &self,
        hash: &str,
        plain: &[u8],
        kind: MediaKind,
        wxam_options: &WxamDecodeOptions,
    ) -> Result<DecodeOutcome, MediaError> {
        if plain.starts_with(WXAM_HEADER_PREFIX) {
            return self.decode_wxam_cached_with_fallback(hash, plain, wxam_options);
        }

        let Some(fmt) = detect_plaintext_image_format(plain) else {
            return Err(MediaError::SampleVerificationFailed(
                "解密后的表情数据未命中有效图像魔数头".to_owned(),
            ));
        };
        let ext = fmt.extension();
        let target = self.cached_path_for_hash(hash, ext);
        if self.lookup_cached(hash, ext).is_none() {
            write_bytes_atomic(&target, plain)?;
        }
        Ok(DecodeOutcome::Decoded {
            kind,
            output_path: target.to_string_lossy().into_owned(),
        })
    }

    fn decode_wxam_cached_with_fallback(
        &self,
        hash: &str,
        wxam_bytes: &[u8],
        wxam_options: &WxamDecodeOptions,
    ) -> Result<DecodeOutcome, MediaError> {
        let effective_fmt = crate::wxam::effective_wxam_output_format(wxam_bytes, wxam_options);
        let wxam_ext = effective_fmt.extension();
        if let Some(hit) = self.lookup_cached(hash, wxam_ext) {
            return Ok(DecodeOutcome::Decoded {
                kind: MediaKind::WxamHevcImage,
                output_path: hit.to_string_lossy().into_owned(),
            });
        }
        if effective_fmt == crate::wxam::WxamOutputFormat::Webp
            && let Some(hit) = self.lookup_cached(hash, "gif")
        {
            return Ok(DecodeOutcome::Decoded {
                kind: MediaKind::WxamHevcImage,
                output_path: hit.to_string_lossy().into_owned(),
            });
        }

        let target = self.cached_path_for_hash(hash, wxam_ext);
        let outcome = decode_wxam_bytes_to_file(wxam_bytes, &target, wxam_options)?;
        if effective_fmt == crate::wxam::WxamOutputFormat::Webp
            && matches!(outcome, DecodeOutcome::FallbackThumbnail { .. })
        {
            let mut gif_opts = wxam_options.clone();
            gif_opts.animated_output_format = Some(crate::wxam::WxamOutputFormat::Gif);
            let gif_target = self.cached_path_for_hash(hash, "gif");
            let gif_outcome = decode_wxam_bytes_to_file(wxam_bytes, &gif_target, &gif_opts)?;
            if matches!(gif_outcome, DecodeOutcome::Decoded { .. }) {
                return Ok(gif_outcome);
            }
        }
        Ok(outcome)
    }

    /// 严格校验白名单缓存键并从当前账号 `media-cache/` 只读读取字节与对应 MIME 类型。
    pub fn read_cached_bytes(&self, cache_key: &str) -> Result<(Vec<u8>, &'static str), MediaError> {
        let mime_type = validate_cache_key_mime(cache_key)?;
        let target = self.cache_dir.join(cache_key);
        let meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(MediaError::CachedMediaNotFound(cache_key.to_owned()));
            }
            Err(err) => {
                return Err(MediaError::io(
                    format!("检查缓存媒体文件 {}", target.display()),
                    &err,
                ));
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(MediaError::InvalidCacheKey(cache_key.to_owned()));
        }
        let canon_cache_dir = normalize_path_for_compare(&self.cache_dir);
        let canon_target = normalize_path_for_compare(&target);
        if !canon_target.starts_with(&canon_cache_dir) {
            return Err(MediaError::InvalidCacheKey(cache_key.to_owned()));
        }
        let bytes = fs::read(&canon_target).map_err(|err| {
            MediaError::io(format!("读取缓存媒体文件 {}", canon_target.display()), &err)
        })?;
        Ok((bytes, mime_type))
    }

    /// 只读分类统计当前账号 `media-cache/` 顶层常规文件；目录不存在时返回全 0 统计且不创建目录。
    pub fn inspect_stats(&self) -> Result<MediaCacheStats, MediaError> {
        let mut stats = MediaCacheStats::empty(&self.account_id);
        let Some(canon_cache_dir) = validate_cache_dir_for_scan(&self.cache_dir)? else {
            return Ok(stats);
        };

        let entries = fs::read_dir(&self.cache_dir).map_err(|err| {
            MediaError::io(format!("列举缓存目录 {}", self.cache_dir.display()), &err)
        })?;

        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                MediaError::io(format!("读取缓存目录项 {}", self.cache_dir.display()), &err)
            })?;
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(MediaError::io(
                        format!("检查缓存条目 {}", path.display()),
                        &err,
                    ));
                }
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            if canonical_child_inside(&path, &canon_cache_dir).is_none() {
                continue;
            }

            let file_bytes = meta.len();
            stats.total_files += 1;
            stats.total_bytes = stats.total_bytes.saturating_add(file_bytes);

            let ext_lower = lowercase_extension(&path);
            match ext_lower.as_deref() {
                Some(ext) if is_image_ext(ext) => {
                    stats.image_files += 1;
                    stats.image_bytes = stats.image_bytes.saturating_add(file_bytes);
                }
                Some(ext) if is_audio_ext(ext) => {
                    stats.audio_files += 1;
                    stats.audio_bytes = stats.audio_bytes.saturating_add(file_bytes);
                }
                _ => {
                    stats.other_files += 1;
                    stats.other_bytes = stats.other_bytes.saturating_add(file_bytes);
                }
            }

            if let Some(mod_unix) = modified_unix_secs(&meta) {
                stats.oldest_modified_unix = Some(
                    stats
                        .oldest_modified_unix
                        .map_or(mod_unix, |prev| prev.min(mod_unix)),
                );
                stats.newest_modified_unix = Some(
                    stats
                        .newest_modified_unix
                        .map_or(mod_unix, |prev| prev.max(mod_unix)),
                );
            }
        }

        Ok(stats)
    }

    /// 按范围与时间条件安全清理当前账号 `media-cache/` 顶层常规文件。
    ///
    /// 仅遍历顶层条目，使用 `fs::symlink_metadata` 严格跳过符号链接、重解析点与子目录
    /// 并计入 `skipped_files`，删除前二次规范化校验目标严格落在 `cache_dir` 内部。
    pub fn clean_cache(
        &self,
        options: &MediaCacheCleanOptions,
    ) -> Result<MediaCacheCleanReport, MediaError> {
        let mut report = MediaCacheCleanReport {
            deleted_files: 0,
            freed_bytes: 0,
            skipped_files: 0,
            remaining_files: 0,
            remaining_bytes: 0,
        };
        let Some(canon_cache_dir) = validate_cache_dir_for_scan(&self.cache_dir)? else {
            return Ok(report);
        };

        let cutoff_unix = options.older_than_days.map(|days| {
            current_unix_secs().saturating_sub(u64::from(days).saturating_mul(86_400))
        });

        let entries = fs::read_dir(&self.cache_dir).map_err(|err| {
            MediaError::io(format!("列举缓存目录 {}", self.cache_dir.display()), &err)
        })?;

        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                MediaError::io(format!("读取缓存目录项 {}", self.cache_dir.display()), &err)
            })?;
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(MediaError::io(
                        format!("检查缓存条目 {}", path.display()),
                        &err,
                    ));
                }
            };

            if meta.file_type().is_symlink() || !meta.is_file() {
                report.skipped_files += 1;
                continue;
            }
            let Some(canon_target) = canonical_child_inside(&path, &canon_cache_dir) else {
                report.skipped_files += 1;
                continue;
            };

            let file_bytes = meta.len();
            let scope_matched = matches_clean_scope(&path, options.scope);
            let age_matched = match cutoff_unix {
                Some(cutoff) => modified_unix_secs(&meta).is_some_and(|ts| ts <= cutoff),
                None => true,
            };

            if !(scope_matched && age_matched) {
                report.remaining_files += 1;
                report.remaining_bytes = report.remaining_bytes.saturating_add(file_bytes);
                continue;
            }

            if !options.dry_run
                && let Err(err) = fs::remove_file(&canon_target)
            {
                if err.kind() == ErrorKind::NotFound {
                    continue;
                }
                return Err(MediaError::io(
                    format!("删除缓存文件 {}", canon_target.display()),
                    &err,
                ));
            }
            report.deleted_files += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(file_bytes);
        }

        Ok(report)
    }
}

fn validate_cache_dir_for_scan(cache_dir: &Path) -> Result<Option<PathBuf>, MediaError> {
    let meta = match fs::symlink_metadata(cache_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(MediaError::io(
                format!("检查缓存目录 {}", cache_dir.display()),
                &err,
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(MediaError::Io {
            context: format!("校验缓存目录 {}", cache_dir.display()),
            message: "media-cache 路径不是常规目录或存在符号链接".to_owned(),
        });
    }
    let canon = fs::canonicalize(cache_dir)
        .map_err(|err| MediaError::io(format!("规范化缓存目录 {}", cache_dir.display()), &err))?;
    Ok(Some(strip_win_verbatim_prefix(canon)))
}

fn canonical_child_inside(path: &Path, canon_cache_dir: &Path) -> Option<PathBuf> {
    let canon_target = strip_win_verbatim_prefix(fs::canonicalize(path).ok()?);
    let parent = canon_target.parent()?;
    if paths_equal_normalized(parent, canon_cache_dir) && canon_target.starts_with(canon_cache_dir) {
        Some(canon_target)
    } else {
        None
    }
}

fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn lowercase_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
}

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "jpg" | "png" | "gif" | "webp" | "bmp")
}

fn is_audio_ext(ext: &str) -> bool {
    ext == "wav"
}

fn is_temp_file(path: &Path) -> bool {
    lowercase_extension(path).as_deref() == Some("tmp")
        || path.file_name().and_then(|s| s.to_str()).is_some_and(|name| {
            name.eq_ignore_ascii_case(".tmp") || name.starts_with(".wxam_")
        })
}

fn matches_clean_scope(path: &Path, scope: MediaCacheCleanScope) -> bool {
    match scope {
        MediaCacheCleanScope::All => true,
        MediaCacheCleanScope::ImagesOnly => {
            lowercase_extension(path).as_deref().is_some_and(is_image_ext)
        }
        MediaCacheCleanScope::AudioOnly => {
            lowercase_extension(path).as_deref().is_some_and(is_audio_ext)
        }
        MediaCacheCleanScope::TempFilesOnly => is_temp_file(path),
    }
}

fn modified_unix_secs(meta: &fs::Metadata) -> Option<u64> {
    let modified = meta.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(duration.as_secs())
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn validate_cache_key_mime(cache_key: &str) -> Result<&'static str, MediaError> {
    let Some((hash, ext)) = cache_key.split_once('.') else {
        return Err(MediaError::InvalidCacheKey(cache_key.to_owned()));
    };
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(MediaError::InvalidCacheKey(cache_key.to_owned()));
    }
    match ext {
        "jpg" => Ok("image/jpeg"),
        "png" => Ok("image/png"),
        "gif" => Ok("image/gif"),
        "webp" => Ok("image/webp"),
        "bmp" => Ok("image/bmp"),
        "wav" => Ok("audio/wav"),
        _ => Err(MediaError::InvalidCacheKey(cache_key.to_owned())),
    }
}

fn validate_account_id(account_id: &str) -> Result<(), MediaError> {
    if account_id.trim().is_empty()
        || account_id.trim() != account_id
        || account_id.chars().any(char::is_control)
        || account_id == "."
        || account_id == ".."
        || account_id.contains('/')
        || account_id.contains('\\')
        || account_id.contains(':')
        || account_id.contains('\0')
    {
        return Err(MediaError::InvalidCacheAccountId(account_id.to_owned()));
    }
    Ok(())
}

/// 规范化解析绝对/相对路径（优先解析最深现存祖先目录），用于安全比对输入与输出是否指向同一目标。
pub(crate) fn normalize_path_for_compare(path: &Path) -> PathBuf {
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
            return out;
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

/// 拒绝向输入源文件同一路径写入解密/转码输出，防止覆盖微信原件或本地音视频源文件。
pub(crate) fn ensure_output_differs_from_input(
    input: &Path,
    output: &Path,
) -> Result<(), MediaError> {
    let in_norm = normalize_path_for_compare(input);
    let out_norm = normalize_path_for_compare(output);
    #[cfg(windows)]
    let same = in_norm
        .to_string_lossy()
        .eq_ignore_ascii_case(&out_norm.to_string_lossy());
    #[cfg(not(windows))]
    let same = in_norm == out_norm;

    if same {
        return Err(MediaError::OutputConflictsWithSource {
            input_path: input.display().to_string(),
            output_path: output.display().to_string(),
        });
    }
    Ok(())
}

/// 在同目录排他创建唯一临时文件（`create_new(true)`），避免并发写入共享固定 `.tmp`。
pub(crate) fn create_exclusive_temp_file(
    target: &Path,
    label: &str,
) -> Result<(PathBuf, File), MediaError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| MediaError::io(format!("创建输出目录 {}", parent.display()), &err))?;
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("media");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    for _ in 0..64_u8 {
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{label}.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(MediaError::io(
                    format!("排他创建临时文件 {}", candidate.display()),
                    &err,
                ));
            }
        }
    }

    Err(MediaError::Io {
        context: format!("排他创建临时文件 {}", target.display()),
        message: "重试分配唯一临时文件名次数耗尽".to_owned(),
    })
}

/// 将字节内容通过排他唯一 `.tmp -> rename` 原子写入目标路径。
pub(crate) fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), MediaError> {
    let (tmp_path, mut tmp_file) = create_exclusive_temp_file(target, "cache")?;

    if let Err(err) = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(MediaError::io(
            format!("写入临时文件 {}", tmp_path.display()),
            &err,
        ));
    }
    drop(tmp_file);

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MediaError::io(
            format!("原子重命名至 {}", target.display()),
            &err,
        ));
    }

    Ok(())
}
