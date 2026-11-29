//! `V1` 单字节异或图片与动态 `V2` 容器解密、`kvcomm` / `KeySet` 双来源密钥与样本校验闸门。

use core::fmt;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use aes::Aes128;
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, KeyInit};
use ecb::Decryptor;
use md5::{Digest as _, Md5};
use memotrace_core_crypto::{KeySet, OfflineV2MediaKey};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::cache::{
    create_exclusive_temp_file, ensure_output_differs_from_input, write_bytes_atomic,
};
use crate::error::MediaError;
use crate::{DecodeOutcome, MediaKind, V2_HEADER_PREFIX, WXAM_HEADER_PREFIX};

const V2_FIXED_HEADER_LEN: usize = 15;
const STREAM_BUF_SIZE: usize = 64 * 1024;

/// 解密后明文图像格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedImageFormat {
    Jpeg,
    Png,
    Gif,
    Bmp,
    Webp,
    Wxam,
}

impl DetectedImageFormat {
    /// 返回标准小写扩展名（不含点号）。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Webp => "webp",
            Self::Wxam => "wxam",
        }
    }
}

/// `V1` 单字节 XOR 探测结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V1XorProbe {
    pub xor_key: u8,
    pub format: DetectedImageFormat,
}

/// 动态 `V2` 容器头信息（15 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V2ContainerHeader {
    pub aes_size: usize,
    pub xor_size: usize,
    pub reserved: u8,
}

/// 由本地 `kvcomm` `code` + `wxid` 派生或 `KeySet` 兜底导入的 `V2` 图片密钥描述（不持久化明文）。
///
/// 所有密钥材料与校验绑定摘要均为私有字段，仅当通过样本魔数头校验后才会将校验摘要与当前密钥材料绑定，
/// 防止绕过样本校验或校验后替换密钥材料。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct V2ImageKeySpec {
    xor_key: u8,
    aes_128_ecb_len: usize,
    aes_key: [u8; 16],
    fingerprint_prefix: [u8; 4],
    verified_key_digest: Option<[u8; 32]>,
}

fn key_material_digest(aes_key: &[u8; 16], xor_key: u8) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(aes_key);
    hasher.update([xor_key]);
    let digest = hasher.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

impl V2ImageKeySpec {
    /// 仅占位构造经样本校验前的未验证状态标记。
    #[must_use]
    pub const fn new_unverified(xor_key: u8) -> Self {
        Self {
            xor_key,
            aes_128_ecb_len: 16,
            aes_key: [0_u8; 16],
            fingerprint_prefix: [0_u8; 4],
            verified_key_digest: None,
        }
    }

    /// 使用原始 16 字节 `AES-128` 密钥与 1 字节 `XOR` 密钥构造（初始未校验）。
    #[must_use]
    pub fn from_raw(aes_key: [u8; 16], xor_key: u8) -> Self {
        let digest = key_material_digest(&aes_key, xor_key);
        Self {
            xor_key,
            aes_128_ecb_len: 16,
            aes_key,
            fingerprint_prefix: [digest[0], digest[1], digest[2], digest[3]],
            verified_key_digest: None,
        }
    }

    /// 从 `core-crypto` 的离线 `OfflineV2MediaKey` 构造（需通过样本头校验后才可批量解密）。
    #[must_use]
    pub fn from_offline_key(offline: &OfflineV2MediaKey) -> Self {
        Self::from_raw(*offline.aes_key(), offline.xor_key())
    }

    /// 从 `KeySet` 读取可选离线 `V2` 图片密钥（初始未校验）。
    pub fn from_key_set(key_set: &KeySet) -> Result<Self, MediaError> {
        let offline = key_set.v2_media_key.as_ref().ok_or_else(|| {
            MediaError::MissingV2Key("KeySet 中未配置离线 v2_media_key".to_owned())
        })?;
        Ok(Self::from_offline_key(offline))
    }

    /// 根据 `kvcomm` `code` 与 `wxid` 派生 `V2` 密钥候选：
    /// 1. 候选 0：小写 `MD5("{code}{wxid}")` 32 位十六进制字符串前 16 个 ASCII 字节；
    /// 2. 候选 1：原始 `MD5("{code}{wxid}")` 16 字节摘要。
    #[must_use]
    pub fn derive_candidates_from_code(code: u64, wxid: &str) -> [Self; 2] {
        let xor_key = (code & 0xFF) as u8;
        let input = Zeroizing::new(format!("{code}{wxid}"));
        let raw_digest = Md5::digest(input.as_bytes());
        let mut raw_key = [0_u8; 16];
        raw_key.copy_from_slice(&raw_digest);

        let hex_full = Zeroizing::new(encode_lower_hex(&raw_key));
        let mut ascii_hex_key = [0_u8; 16];
        ascii_hex_key.copy_from_slice(&hex_full.as_bytes()[..16]);

        let hex_candidate = Self::from_raw(ascii_hex_key, xor_key);
        let raw_candidate = Self::from_raw(raw_key, xor_key);
        raw_key.zeroize();
        ascii_hex_key.zeroize();

        [hex_candidate, raw_candidate]
    }

    /// 返回不可逆的 `SHA-256` 前 4 字节脱敏指纹。
    #[must_use]
    pub fn redacted_tag(&self) -> String {
        format!(
            "fp:{:02x}{:02x}{:02x}{:02x}",
            self.fingerprint_prefix[0],
            self.fingerprint_prefix[1],
            self.fingerprint_prefix[2],
            self.fingerprint_prefix[3]
        )
    }

    /// 返回当前密钥材料是否已通过真实样本魔数头校验（校验状态绑定到具体密钥材料）。
    #[must_use]
    pub fn is_sample_verified(&self) -> bool {
        self.aes_128_ecb_len == 16
            && self.verified_key_digest == Some(key_material_digest(&self.aes_key, self.xor_key))
    }

    /// 返回预期 `AES-128-ECB` 密钥字节长度。
    #[must_use]
    pub const fn aes_128_ecb_len(&self) -> usize {
        self.aes_128_ecb_len
    }
}

impl fmt::Debug for V2ImageKeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("V2ImageKeySpec")
            .field("xor_key", &"[REDACTED]")
            .field("aes_key", &"[REDACTED]")
            .field("aes_128_ecb_len", &self.aes_128_ecb_len)
            .field("sample_verified", &self.is_sample_verified())
            .field("fingerprint_prefix", &self.redacted_tag())
            .finish_non_exhaustive()
    }
}

pub(crate) fn encode_lower_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(LUT[usize::from(b >> 4)]));
        out.push(char::from(LUT[usize::from(b & 0x0F)]));
    }
    out
}

/// 识别明文图像头部魔数。
#[must_use]
pub fn detect_plaintext_image_format(data: &[u8]) -> Option<DetectedImageFormat> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(DetectedImageFormat::Jpeg)
    } else if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(DetectedImageFormat::Png)
    } else if data.starts_with(b"GIF8") {
        Some(DetectedImageFormat::Gif)
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some(DetectedImageFormat::Webp)
    } else if data.starts_with(WXAM_HEADER_PREFIX) {
        Some(DetectedImageFormat::Wxam)
    } else if data.len() >= 14 && data.starts_with(b"BM") && data[6..10] == [0, 0, 0, 0] {
        Some(DetectedImageFormat::Bmp)
    } else {
        None
    }
}

/// `V2` 样本先验校验要求严格命中 `JPEG` / `PNG` / `GIF` / `WxAM` 魔数头。
#[must_use]
pub fn detect_v2_sample_format(data: &[u8]) -> Option<DetectedImageFormat> {
    match detect_plaintext_image_format(data) {
        Some(
            fmt @ (DetectedImageFormat::Jpeg
            | DetectedImageFormat::Png
            | DetectedImageFormat::Gif
            | DetectedImageFormat::Wxam),
        ) => Some(fmt),
        _ => None,
    }
}

/// 判断 `.dat` 或媒体数据头所属容器类型。
#[must_use]
pub fn detect_dat_kind(data: &[u8]) -> MediaKind {
    if data.starts_with(V2_HEADER_PREFIX) {
        MediaKind::V2AesImage
    } else if data.starts_with(WXAM_HEADER_PREFIX) {
        MediaKind::WxamHevcImage
    } else {
        MediaKind::LegacyXorImage
    }
}

/// 根据常见图像魔数头从 `V1` 异或加密字节前缀自动推导单字节 `XOR` 键与图像格式。
pub fn probe_v1_xor_header(header: &[u8]) -> Result<V1XorProbe, MediaError> {
    if header.len() < 2 {
        return Err(MediaError::InvalidV1XorHeader);
    }

    let checks: [(&[u8], DetectedImageFormat); 4] = [
        (&[0xFF, 0xD8, 0xFF], DetectedImageFormat::Jpeg),
        (&[0x89, b'P', b'N', b'G'], DetectedImageFormat::Png),
        (b"GIF8", DetectedImageFormat::Gif),
        (WXAM_HEADER_PREFIX, DetectedImageFormat::Wxam),
    ];

    for (magic, format) in checks {
        if header.len() >= magic.len() {
            let key = header[0] ^ magic[0];
            if magic
                .iter()
                .enumerate()
                .all(|(idx, &expected)| (header[idx] ^ key) == expected)
            {
                return Ok(V1XorProbe { xor_key: key, format });
            }
        }
    }

    if header.len() >= 12 {
        let key = header[0] ^ b'R';
        let riff_ok = b"RIFF"
            .iter()
            .enumerate()
            .all(|(idx, &expected)| (header[idx] ^ key) == expected);
        let webp_ok = b"WEBP"
            .iter()
            .enumerate()
            .all(|(idx, &expected)| (header[8 + idx] ^ key) == expected);
        if riff_ok && webp_ok {
            return Ok(V1XorProbe {
                xor_key: key,
                format: DetectedImageFormat::Webp,
            });
        }
    }

    if header.len() >= 14 {
        let bmp_key = header[0] ^ b'B';
        if (header[1] ^ bmp_key) == b'M' && header[6..10].iter().all(|&b| (b ^ bmp_key) == 0) {
            return Ok(V1XorProbe {
                xor_key: bmp_key,
                format: DetectedImageFormat::Bmp,
            });
        }
    }

    Err(MediaError::InvalidV1XorHeader)
}

/// 对 `V1` 单字节 XOR 加密字节切片执行整块探测并解密。
pub fn decrypt_v1_xor_bytes(data: &[u8]) -> Result<(Vec<u8>, V1XorProbe), MediaError> {
    let probe = probe_v1_xor_header(data)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend(data.iter().map(|&b| b ^ probe.xor_key));
    Ok((out, probe))
}

/// 流式探测并解密 `V1` 单字节 XOR 加密流（恒定 64 KiB 缓冲内存）。
pub fn decrypt_v1_xor_stream<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
) -> Result<V1XorProbe, MediaError> {
    let mut head = [0_u8; 16];
    let mut head_len = 0_usize;
    while head_len < head.len() {
        let n = reader
            .read(&mut head[head_len..])
            .map_err(|err| MediaError::io("读取 V1 XOR 媒体头", &err))?;
        if n == 0 {
            break;
        }
        head_len += n;
    }

    let probe = probe_v1_xor_header(&head[..head_len])?;
    for byte in &mut head[..head_len] {
        *byte ^= probe.xor_key;
    }
    writer
        .write_all(&head[..head_len])
        .map_err(|err| MediaError::io("写入 V1 XOR 解密头", &err))?;

    let mut buf = vec![0_u8; STREAM_BUF_SIZE];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| MediaError::io("流式读取 V1 XOR 媒体", &err))?;
        if n == 0 {
            break;
        }
        for byte in &mut buf[..n] {
            *byte ^= probe.xor_key;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|err| MediaError::io("流式写入 V1 XOR 解密体", &err))?;
    }

    writer
        .flush()
        .map_err(|err| MediaError::io("刷新 V1 XOR 输出流", &err))?;

    Ok(probe)
}

/// 只读读取本地 `V1` XOR `.dat` 文件并流式解密原子落盘至 `output`。
pub fn decrypt_v1_xor_file(input: &Path, output: &Path) -> Result<DecodeOutcome, MediaError> {
    ensure_output_differs_from_input(input, output)?;
    let file =
        File::open(input).map_err(|err| MediaError::io(format!("打开 V1 文件 {}", input.display()), &err))?;
    let reader = BufReader::new(file);

    let (tmp_path, tmp_file) = create_exclusive_temp_file(output, "v1")?;

    let probe = {
        let writer = BufWriter::new(tmp_file);
        match decrypt_v1_xor_stream(reader, writer) {
            Ok(probe) => probe,
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    };

    if let Err(err) = fs::rename(&tmp_path, output) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MediaError::io(
            format!("原子落盘 V1 解密文件 {}", output.display()),
            &err,
        ));
    }

    let kind = if probe.format == DetectedImageFormat::Wxam {
        MediaKind::WxamHevcImage
    } else {
        MediaKind::LegacyXorImage
    };

    Ok(DecodeOutcome::Decoded {
        kind,
        output_path: output.to_string_lossy().into_owned(),
    })
}

/// 解析 15 字节动态 `V2` 容器头并校验分段长度边界（兼容 `aes_size` 为明文长经 `PKCS#7` 对齐密文长，及已对齐密文长）。
pub fn parse_v2_header(data: &[u8]) -> Result<V2ContainerHeader, MediaError> {
    if data.len() < V2_FIXED_HEADER_LEN {
        return Err(MediaError::InvalidV2Container(format!(
            "容器长度不足 {V2_FIXED_HEADER_LEN} 字节：实际 {} 字节",
            data.len()
        )));
    }
    if &data[..V2_HEADER_PREFIX.len()] != V2_HEADER_PREFIX {
        return Err(MediaError::InvalidV2Container(
            "缺少 V2 容器魔数头 \\x07\\x08V2\\x08\\x07".to_owned(),
        ));
    }

    let aes_size = usize::try_from(u32::from_le_bytes([data[6], data[7], data[8], data[9]]))
        .map_err(|_| MediaError::InvalidV2Container("aes_size 超出平台 usize 上限".to_owned()))?;
    let xor_size = usize::try_from(u32::from_le_bytes([data[10], data[11], data[12], data[13]]))
        .map_err(|_| MediaError::InvalidV2Container("xor_size 超出平台 usize 上限".to_owned()))?;
    let reserved = data[14];

    let body_len = data.len() - V2_FIXED_HEADER_LEN;
    let valid_bounds = if aes_size == 0 {
        xor_size <= body_len
    } else {
        let padded_ok = pkcs7_padded_len(aes_size)
            .and_then(|padded| padded.checked_add(xor_size))
            .is_some_and(|total| total <= body_len);
        let aligned_ok = aes_size.is_multiple_of(16)
            && aes_size
                .checked_add(xor_size)
                .is_some_and(|total| total <= body_len);
        padded_ok || aligned_ok
    };

    if !valid_bounds {
        return Err(MediaError::InvalidV2Container(format!(
            "容器负载越界或分段长度非法：aes_size({aes_size}) + xor_size({xor_size}) vs body_len({body_len})"
        )));
    }

    Ok(V2ContainerHeader {
        aes_size,
        xor_size,
        reserved,
    })
}

fn pkcs7_padded_len(plain_len: usize) -> Option<usize> {
    if plain_len == 0 {
        return Some(0);
    }
    let blocks = plain_len / 16;
    blocks.checked_add(1)?.checked_mul(16)
}

fn try_decrypt_v2_segment(
    body: &[u8],
    cipher_len: usize,
    xor_size: usize,
    aes_key: &[u8; 16],
    xor_key: u8,
) -> Result<Vec<u8>, MediaError> {
    let total_needed = cipher_len
        .checked_add(xor_size)
        .ok_or_else(|| MediaError::InvalidV2Container("V2 分段长度溢出".to_owned()))?;
    if total_needed > body.len() {
        return Err(MediaError::InvalidV2Container(format!(
            "容器负载越界：cipher_len({cipher_len}) + xor_size({xor_size}) > body_len({})",
            body.len()
        )));
    }

    let (aes_cipher, rest) = body.split_at(cipher_len);
    let mid_len = rest.len() - xor_size;
    let (middle_plain, xor_tail) = rest.split_at(mid_len);

    let mut plain = Vec::with_capacity(body.len());

    if !aes_cipher.is_empty() {
        let mut block_buf = aes_cipher.to_vec();
        let decryptor = Decryptor::<Aes128>::new_from_slice(aes_key)
            .map_err(|err| MediaError::AesDecryptFailed(format!("初始化 AES-128 失败：{err}")))?;
        let unpadded = decryptor
            .decrypt_padded_mut::<Pkcs7>(&mut block_buf)
            .map_err(|_| {
                MediaError::AesDecryptFailed(
                    "AES-128-ECB PKCS7 去填充失败（密钥不匹配或密文损坏）".to_owned(),
                )
            })?;
        plain.extend_from_slice(unpadded);
    }

    plain.extend_from_slice(middle_plain);
    plain.extend(xor_tail.iter().map(|&b| b ^ xor_key));

    Ok(plain)
}

fn decrypt_v2_raw_with_spec(
    data: &[u8],
    aes_key: &[u8; 16],
    xor_key: u8,
) -> Result<Vec<u8>, MediaError> {
    let header = parse_v2_header(data)?;
    let body = &data[V2_FIXED_HEADER_LEN..];

    if header.aes_size == 0 {
        return try_decrypt_v2_segment(body, 0, header.xor_size, aes_key, xor_key);
    }

    let mut last_err = None;
    if let Some(padded_len) = pkcs7_padded_len(header.aes_size)
        && padded_len
            .checked_add(header.xor_size)
            .is_some_and(|total| total <= body.len())
    {
        match try_decrypt_v2_segment(body, padded_len, header.xor_size, aes_key, xor_key) {
            Ok(plain) => return Ok(plain),
            Err(err) => last_err = Some(err),
        }
    }

    if header.aes_size.is_multiple_of(16)
        && header
            .aes_size
            .checked_add(header.xor_size)
            .is_some_and(|total| total <= body.len())
    {
        return try_decrypt_v2_segment(body, header.aes_size, header.xor_size, aes_key, xor_key);
    }

    Err(last_err.unwrap_or_else(|| {
        MediaError::InvalidV2Container("V2 容器 AES 分段长度无法匹配密文主体".to_owned())
    }))
}

/// 样本先验校验闸门：使用账号真实 `V2` `.dat` 样本验证密钥，仅命中 `JPEG`/`PNG`/`GIF`/`WxAM`
/// 魔数头时才将校验状态绑定到当前密钥材料摘要。
pub fn verify_v2_key_with_sample(
    spec: &mut V2ImageKeySpec,
    sample_v2_dat: &[u8],
) -> Result<DetectedImageFormat, MediaError> {
    spec.verified_key_digest = None;
    if spec.aes_128_ecb_len != 16 {
        return Err(MediaError::SampleVerificationFailed(format!(
            "非法 AES 密钥长度：期望 16，实际 {}",
            spec.aes_128_ecb_len
        )));
    }

    let plain = decrypt_v2_raw_with_spec(sample_v2_dat, &spec.aes_key, spec.xor_key)
        .map_err(|err| MediaError::SampleVerificationFailed(err.to_string()))?;

    let Some(format) = detect_v2_sample_format(&plain) else {
        return Err(MediaError::SampleVerificationFailed(
            "解密明文未命中 JPEG/PNG/GIF/WxAM 有效魔数头".to_owned(),
        ));
    };

    spec.verified_key_digest = Some(key_material_digest(&spec.aes_key, spec.xor_key));
    Ok(format)
}

/// 使用已通过样本校验的 `V2ImageKeySpec` 解密单个动态 `V2` 容器字节切片。
pub fn decrypt_v2_bytes(data: &[u8], key: &V2ImageKeySpec) -> Result<Vec<u8>, MediaError> {
    if !key.is_sample_verified() {
        return Err(MediaError::UnverifiedV2Key);
    }
    decrypt_v2_raw_with_spec(data, &key.aes_key, key.xor_key)
}

/// 使用已校验的 `V2ImageKeySpec` 只读读取 `V2` `.dat` 文件并原子写入解密文件。
pub fn decrypt_v2_file(
    input: &Path,
    output: &Path,
    key: &V2ImageKeySpec,
) -> Result<DecodeOutcome, MediaError> {
    if !key.is_sample_verified() {
        return Err(MediaError::UnverifiedV2Key);
    }
    ensure_output_differs_from_input(input, output)?;
    let encrypted = fs::read(input)
        .map_err(|err| MediaError::io(format!("读取 V2 文件 {}", input.display()), &err))?;
    let decrypted = decrypt_v2_bytes(&encrypted, key)?;
    write_bytes_atomic(output, &decrypted)?;

    let kind = if decrypted.starts_with(WXAM_HEADER_PREFIX) {
        MediaKind::WxamHevcImage
    } else {
        MediaKind::V2AesImage
    };

    Ok(DecodeOutcome::Decoded {
        kind,
        output_path: output.to_string_lossy().into_owned(),
    })
}

/// 批量解密 `V2` `.dat` 文件至 `output_dir`；未通过样本先验校验直接拒绝执行。
pub fn batch_decrypt_v2_files(
    inputs: &[PathBuf],
    output_dir: &Path,
    key: &V2ImageKeySpec,
) -> Result<Vec<DecodeOutcome>, MediaError> {
    if !key.is_sample_verified() {
        return Err(MediaError::UnverifiedV2Key);
    }
    fs::create_dir_all(output_dir)
        .map_err(|err| MediaError::io(format!("创建批量输出目录 {}", output_dir.display()), &err))?;

    let mut outcomes = Vec::with_capacity(inputs.len());
    for input in inputs {
        let encrypted = fs::read(input)
            .map_err(|err| MediaError::io(format!("读取 V2 文件 {}", input.display()), &err))?;
        let decrypted = decrypt_v2_bytes(&encrypted, key)?;
        let ext = detect_plaintext_image_format(&decrypted)
            .map_or("bin", DetectedImageFormat::extension);
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("image");
        let target = output_dir.join(format!("{stem}.{ext}"));
        ensure_output_differs_from_input(input, &target)?;
        write_bytes_atomic(&target, &decrypted)?;
        let kind = if decrypted.starts_with(WXAM_HEADER_PREFIX) {
            MediaKind::WxamHevcImage
        } else {
            MediaKind::V2AesImage
        };
        outcomes.push(DecodeOutcome::Decoded {
            kind,
            output_path: target.to_string_lossy().into_owned(),
        });
    }

    Ok(outcomes)
}

/// 自动区分 `V1` XOR 与动态 `V2` `.dat` 文件并解密落盘（`V2` 文件必须提供已通过样本校验的密钥）。
pub fn decrypt_dat_file(
    input: &Path,
    output: &Path,
    v2_key: Option<&V2ImageKeySpec>,
) -> Result<DecodeOutcome, MediaError> {
    let mut file =
        File::open(input).map_err(|err| MediaError::io(format!("打开媒体文件 {}", input.display()), &err))?;
    let mut prefix = [0_u8; V2_HEADER_PREFIX.len()];
    let n = file
        .read(&mut prefix)
        .map_err(|err| MediaError::io(format!("探测媒体头 {}", input.display()), &err))?;
    if n == V2_HEADER_PREFIX.len() && &prefix == V2_HEADER_PREFIX {
        let key = v2_key.ok_or_else(|| {
            MediaError::MissingV2Key(format!(
                "文件 {} 为动态 V2 容器，但未提供已校验密钥",
                input.display()
            ))
        })?;
        return decrypt_v2_file(input, output, key);
    }
    decrypt_v1_xor_file(input, output)
}

/// 从 `kvcomm` `key_*.statistic` 文件内容中按优先级提取候选整型 `code`。
#[must_use]
pub fn extract_kvcomm_codes(bytes: &[u8]) -> Vec<u64> {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    let mut push_code = |val: u64| {
        if val > 0 && seen.insert(val) {
            ordered.push(val);
        }
    };

    if let Ok(text) = std::str::from_utf8(bytes) {
        let trimmed = text.trim();
        if let Ok(val) = trimmed.parse::<u64>() {
            push_code(val);
        }

        // 识别文本 key=value / "code": value 模式。
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(pos) = lower.find("code") {
                let after = &line[pos + 4..];
                for val in extract_ascii_uints(after, 1) {
                    push_code(val);
                }
            }
        }
    }

    // 识别 protobuf varint 字段（tag wire_type=0）。
    extract_protobuf_varints(bytes, &mut push_code);

    // 4B / 8B 纯二进制整数统计文件。
    if bytes.len() == 4 {
        push_code(u64::from(u32::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ])));
    } else if bytes.len() == 8 {
        push_code(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]));
    }

    // 兜底提取文本/混合二进制中不少于 4 位的连续十进制数字。
    for val in extract_ascii_uints_bytes(bytes, 4) {
        push_code(val);
    }

    ordered
}

fn extract_ascii_uints(s: &str, min_digits: usize) -> Vec<u64> {
    extract_ascii_uints_bytes(s.as_bytes(), min_digits)
}

fn extract_ascii_uints_bytes(bytes: &[u8], min_digits: usize) -> Vec<u64> {
    let mut out = Vec::new();
    let mut idx = 0_usize;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_digit() {
            let start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                idx += 1;
            }
            if idx - start >= min_digits
                && let Ok(text) = std::str::from_utf8(&bytes[start..idx])
                && let Ok(val) = text.parse::<u64>()
            {
                out.push(val);
            }
        } else {
            idx += 1;
        }
    }
    out
}

fn extract_protobuf_varints(bytes: &[u8], push_code: &mut impl FnMut(u64)) {
    let mut idx = 0_usize;
    while idx < bytes.len() {
        let Some((tag, next_idx)) = read_varint(bytes, idx) else {
            break;
        };
        let wire_type = tag & 0x07;
        let field_no = tag >> 3;
        if field_no == 0 {
            break;
        }
        idx = next_idx;
        match wire_type {
            0 => {
                let Some((val, after_val)) = read_varint(bytes, idx) else {
                    break;
                };
                push_code(val);
                idx = after_val;
            }
            1 => {
                if idx + 8 > bytes.len() {
                    break;
                }
                idx += 8;
            }
            2 => {
                let Some((len, after_len)) = read_varint(bytes, idx) else {
                    break;
                };
                let Ok(len_usize) = usize::try_from(len) else {
                    break;
                };
                if after_len.checked_add(len_usize).is_none_or(|end| end > bytes.len()) {
                    break;
                }
                idx = after_len + len_usize;
            }
            5 => {
                if idx + 4 > bytes.len() {
                    break;
                }
                idx += 4;
            }
            _ => break,
        }
    }
}

fn read_varint(bytes: &[u8], mut idx: usize) -> Option<(u64, usize)> {
    let mut value = 0_u64;
    let mut shift = 0_u32;
    while idx < bytes.len() && shift < 64 {
        let byte = bytes[idx];
        idx += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Some((value, idx));
        }
        shift += 7;
    }
    None
}

/// 从 `key_<digits>_*.statistic` 或 `key_<digits>.statistic` 文件名中提取整型 `code`。
#[must_use]
pub fn extract_code_from_kvcomm_filename(file_name: &str) -> Option<u64> {
    let stem = file_name
        .strip_prefix("key_")?
        .strip_suffix(".statistic")?;
    let digits = stem.split('_').next()?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&v| v > 0)
}

/// 扫描 `kvcomm` 目录（或 `xwechat` 配置根目录）中匹配 `key_*.statistic` 的统计文件。
pub fn find_kvcomm_statistic_files(kvcomm_dir: &Path) -> Result<Vec<PathBuf>, MediaError> {
    if !kvcomm_dir.is_dir() {
        return Err(MediaError::KvcommParseFailed(format!(
            "kvcomm 目录不存在：{}",
            kvcomm_dir.display()
        )));
    }
    let mut files = collect_statistic_files_in_dir(kvcomm_dir)?;
    if files.is_empty() {
        for rel in ["net/kvcomm", "net_1/kvcomm", "net_2/kvcomm", "ilink/kvcomm"] {
            let sub = kvcomm_dir.join(rel);
            if sub.is_dir() {
                files.extend(collect_statistic_files_in_dir(&sub)?);
            }
        }
    }
    if files.is_empty() {
        collect_statistic_files_recursive(kvcomm_dir, 0, 3, &mut files);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn collect_statistic_files_in_dir(dir: &Path) -> Result<Vec<PathBuf>, MediaError> {
    let entries = fs::read_dir(dir)
        .map_err(|err| MediaError::io(format!("读取 kvcomm 目录 {}", dir.display()), &err))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && let Some(name) = path.file_name().and_then(|s| s.to_str())
            && name.starts_with("key_")
            && name.ends_with(".statistic")
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn collect_statistic_files_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<PathBuf>,
) {
    if depth >= max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && name.starts_with("key_")
                && name.ends_with(".statistic")
            {
                out.push(path);
            }
        } else if path.is_dir() {
            collect_statistic_files_recursive(&path, depth + 1, max_depth, out);
        }
    }
}

pub(crate) fn candidate_wxid_forms(wxid: &str) -> Vec<String> {
    let trimmed = wxid.trim();
    let mut forms = Vec::new();
    if !trimmed.is_empty() {
        forms.push(trimmed.to_owned());
        if trimmed.starts_with("wxid_")
            && let Some((head, tail)) = trimmed.rsplit_once('_')
            && tail.len() == 4
            && tail.bytes().all(|b| b.is_ascii_hexdigit())
            && head.starts_with("wxid_")
            && head.len() > "wxid_".len()
        {
            forms.push(head.to_owned());
        }
    }
    forms
}

/// 从 `kvcomm` 目录收集去重保序的整型 `code` 列表（文件名 `key_<digits>_*.statistic` 优先，其次文件内容）。
pub(crate) fn collect_kvcomm_codes_from_dir(kvcomm_dir: &Path) -> Result<Vec<u64>, MediaError> {
    let files = find_kvcomm_statistic_files(kvcomm_dir)?;
    if files.is_empty() {
        return Err(MediaError::MissingV2Key(format!(
            "目录 {} 中未找到 key_*.statistic 文件",
            kvcomm_dir.display()
        )));
    }

    let mut seen_codes = BTreeSet::new();
    let mut ordered_codes = Vec::new();

    // 先收集全部文件名 code（微信 4.x 真实格式：key_<code数字>_*.statistic）
    for path in &files {
        if let Some(name) = path.file_name().and_then(|s| s.to_str())
            && let Some(code) = extract_code_from_kvcomm_filename(name)
            && seen_codes.insert(code)
        {
            ordered_codes.push(code);
        }
    }
    // 再补充文件内容中的整型 code
    for path in &files {
        if let Ok(bytes) = fs::read(path) {
            for code in extract_kvcomm_codes(&bytes) {
                if seen_codes.insert(code) {
                    ordered_codes.push(code);
                }
            }
        }
    }

    Ok(ordered_codes)
}

/// 从本机 `kvcomm` 目录提取 `code`（优先文件名 `key_<code数字>_*.statistic`，辅以文件内容）
/// 并结合 `wxid` 派生 `V2` 密钥，经样本校验通过后返回。
pub fn derive_and_verify_v2_key_from_kvcomm(
    kvcomm_dir: &Path,
    wxid: &str,
    sample_v2_dat: &[u8],
) -> Result<V2ImageKeySpec, MediaError> {
    let ordered_codes = collect_kvcomm_codes_from_dir(kvcomm_dir)?;
    let wxids = candidate_wxid_forms(wxid);

    for code in ordered_codes {
        for candidate_wxid in &wxids {
            for mut candidate in V2ImageKeySpec::derive_candidates_from_code(code, candidate_wxid) {
                if verify_v2_key_with_sample(&mut candidate, sample_v2_dat).is_ok() {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(MediaError::SampleVerificationFailed(
        "已尝试 kvcomm 提取出的全部 code 派生候选，均未能将样本解密为合法图像魔数头".to_owned(),
    ))
}

/// 双来源解析并验真 `V2` 图片密钥：
/// 1. 优先尝试从本机 `kvcomm` `key_*.statistic` + `wxid` 派生并经样本校验；
/// 2. 缺少或未命中时，回退读取 `KeySet.v2_media_key` 并强制执行相同的样本头先验校验。
pub fn resolve_and_verify_v2_key(
    kvcomm_dir: Option<&Path>,
    wxid: Option<&str>,
    key_set: Option<&KeySet>,
    sample_v2_dat: &[u8],
) -> Result<V2ImageKeySpec, MediaError> {
    let mut kvcomm_err = None;
    if let (Some(dir), Some(account_wxid)) = (kvcomm_dir, wxid)
        && !account_wxid.trim().is_empty()
        && dir.is_dir()
    {
        match derive_and_verify_v2_key_from_kvcomm(dir, account_wxid, sample_v2_dat) {
            Ok(verified) => return Ok(verified),
            Err(err) => kvcomm_err = Some(err),
        }
    }

    if let Some(ks) = key_set
        && ks.v2_media_key.is_some()
    {
        let mut offline_spec = V2ImageKeySpec::from_key_set(ks)?;
        verify_v2_key_with_sample(&mut offline_spec, sample_v2_dat)?;
        return Ok(offline_spec);
    }

    if let Some(err) = kvcomm_err {
        return Err(err);
    }

    Err(MediaError::MissingV2Key(
        "未提供可用的 kvcomm 统计目录/wxid，且 KeySet 中无离线 v2_media_key".to_owned(),
    ))
}
