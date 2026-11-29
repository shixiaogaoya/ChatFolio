//! 账号隔离媒体缓存（`accounts/<account_id>/media-cache/`），支持内容 `SHA-256` 去重与原子写入。

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::MediaError;
use crate::image::{
    DetectedImageFormat, V2ImageKeySpec, decrypt_v1_xor_bytes, decrypt_v2_bytes,
    detect_plaintext_image_format,
};
use crate::silk::decode_silk_bytes_to_wav_bytes;
use crate::wxam::{WxamDecodeOptions, decode_wxam_bytes_to_file};
use crate::{DecodeOutcome, MediaKind, V2_HEADER_PREFIX, WXAM_HEADER_PREFIX};

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 账号隔离的本地媒体解码缓存管理器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountMediaCache {
    account_id: String,
    cache_dir: PathBuf,
}

impl AccountMediaCache {
    /// 在 `<workspace_root>/accounts/<account_id>/media-cache/` 初始化账号媒体缓存。
    pub fn open(workspace_root: impl AsRef<Path>, account_id: &str) -> Result<Self, MediaError> {
        validate_account_id(account_id)?;
        let cache_dir = workspace_root
            .as_ref()
            .join("accounts")
            .join(account_id)
            .join("media-cache");
        fs::create_dir_all(&cache_dir).map_err(|err| {
            MediaError::io(format!("创建账号缓存目录 {}", cache_dir.display()), &err)
        })?;
        Ok(Self {
            account_id: account_id.to_owned(),
            cache_dir,
        })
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
            let wxam_ext = wxam_options.output_format.extension();
            if let Some(hit) = self.lookup_cached(&hash, wxam_ext) {
                return Ok(DecodeOutcome::Decoded {
                    kind: MediaKind::WxamHevcImage,
                    output_path: hit.to_string_lossy().into_owned(),
                });
            }
            let target = self.cached_path_for_hash(&hash, wxam_ext);
            return decode_wxam_bytes_to_file(raw, &target, wxam_options);
        }

        let (kind, plain, ext) = if raw.starts_with(V2_HEADER_PREFIX) {
            for candidate_ext in ["jpg", "png", "gif", "webp", "bmp"] {
                if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                    return Ok(DecodeOutcome::Decoded {
                        kind: MediaKind::V2AesImage,
                        output_path: hit.to_string_lossy().into_owned(),
                    });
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
            for candidate_ext in ["jpg", "png", "gif", "webp", "bmp"] {
                if let Some(hit) = self.lookup_cached(&hash, candidate_ext) {
                    return Ok(DecodeOutcome::Decoded {
                        kind: MediaKind::LegacyXorImage,
                        output_path: hit.to_string_lossy().into_owned(),
                    });
                }
            }
            let (plain, probe) = decrypt_v1_xor_bytes(raw)?;
            (MediaKind::LegacyXorImage, plain, probe.format.extension())
        };

        if plain.starts_with(WXAM_HEADER_PREFIX) {
            let wxam_ext = wxam_options.output_format.extension();
            if let Some(hit) = self.lookup_cached(&hash, wxam_ext) {
                return Ok(DecodeOutcome::Decoded {
                    kind: MediaKind::WxamHevcImage,
                    output_path: hit.to_string_lossy().into_owned(),
                });
            }
            let target = self.cached_path_for_hash(&hash, wxam_ext);
            return decode_wxam_bytes_to_file(&plain, &target, wxam_options);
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
