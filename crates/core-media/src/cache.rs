//! 账号隔离媒体缓存（`accounts/<account_id>/media-cache/`），支持内容 `SHA-256` 去重与原子写入。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// 生成同目录下的唯一临时文件路径，用于 `.tmp -> rename` 原子写入。
pub(crate) fn unique_tmp_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("media");
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".{file_name}.tmp.{pid}.{seq}"))
}

/// 将字节内容通过同目录 `.tmp -> rename` 原子写入目标路径。
pub(crate) fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), MediaError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| MediaError::io(format!("创建输出目录 {}", parent.display()), &err))?;
    let tmp_path = unique_tmp_path(target);

    {
        let mut tmp_file = File::create(&tmp_path).map_err(|err| {
            MediaError::io(format!("创建临时文件 {}", tmp_path.display()), &err)
        })?;
        if let Err(err) = tmp_file.write_all(bytes).and_then(|()| tmp_file.flush()) {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(MediaError::io(
                format!("写入临时文件 {}", tmp_path.display()),
                &err,
            ));
        }
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MediaError::io(
            format!("原子重命名至 {}", target.display()),
            &err,
        ));
    }

    Ok(())
}
