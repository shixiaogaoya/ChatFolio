//! 微信 4.x 本地自定义表情离线密钥派生（`kvcomm` `code` + `wxid` + `EMOTICON`）与 `AES-128-CBC` 解密验真。

use core::fmt;
use std::path::Path;

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut as _, KeyIvInit as _};
use md5::{Digest as _, Md5};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::MediaError;
use crate::image::{
    DetectedImageFormat, candidate_wxid_forms, collect_kvcomm_codes_from_dir,
    detect_plaintext_image_format, encode_lower_hex,
};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// 由本地 `kvcomm` `code` + `wxid` 派生的微信 4.x 自定义表情 `AES-128-CBC` 密钥（不持久化明文）。
///
/// 所有密钥材料与样本校验绑定摘要均为私有字段，仅当通过样本魔数头校验后才会将校验摘要与当前密钥材料绑定，
/// 防止绕过样本校验或校验后替换密钥材料。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct EmoticonKeySpec {
    aes_key: [u8; 16],
    fingerprint_prefix: [u8; 4],
    verified_key_digest: Option<[u8; 32]>,
}

fn key_material_digest(aes_key: &[u8; 16]) -> [u8; 32] {
    let digest = Sha256::digest(aes_key);
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

impl EmoticonKeySpec {
    /// 使用原始 16 字节 `AES-128-CBC` 密钥构造（初始未通过样本校验）。
    #[must_use]
    pub fn from_raw(aes_key: [u8; 16]) -> Self {
        let digest = key_material_digest(&aes_key);
        Self {
            aes_key,
            fingerprint_prefix: [digest[0], digest[1], digest[2], digest[3]],
            verified_key_digest: None,
        }
    }

    /// 根据 `kvcomm` `code` 与 `wxid` 派生微信 4.x 自定义表情密钥候选：
    /// 1. 候选 0：原始 `MD5("{code}{wxid}EMOTICON")` 16 字节摘要；
    /// 2. 候选 1：小写 `MD5("{code}{wxid}EMOTICON")` 32 位十六进制字符串前 16 个 ASCII 字节。
    #[must_use]
    pub fn derive_candidates_from_code(code: u64, wxid: &str) -> [Self; 2] {
        let input = Zeroizing::new(format!("{code}{wxid}EMOTICON"));
        let raw_digest = Md5::digest(input.as_bytes());
        let mut raw_key = [0_u8; 16];
        raw_key.copy_from_slice(&raw_digest);

        let hex_full = Zeroizing::new(encode_lower_hex(&raw_key));
        let mut ascii_hex_key = [0_u8; 16];
        ascii_hex_key.copy_from_slice(&hex_full.as_bytes()[..16]);

        let raw_candidate = Self::from_raw(raw_key);
        let hex_candidate = Self::from_raw(ascii_hex_key);
        raw_key.zeroize();
        ascii_hex_key.zeroize();

        [raw_candidate, hex_candidate]
    }

    /// 返回不可逆的 `SHA-256` 前 4 字节（8 位十六进制）脱敏指纹。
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
        self.verified_key_digest == Some(key_material_digest(&self.aes_key))
    }
}

impl fmt::Debug for EmoticonKeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmoticonKeySpec")
            .field("aes_key", &"[REDACTED]")
            .field("sample_verified", &self.is_sample_verified())
            .field("fingerprint_prefix", &self.redacted_tag())
            .finish_non_exhaustive()
    }
}

fn decrypt_cbc_raw_checked(
    data: &[u8],
    aes_key: &[u8; 16],
) -> Result<(Vec<u8>, DetectedImageFormat), MediaError> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(MediaError::AesDecryptFailed(format!(
            "表情 AES-128-CBC 密文长度非法（须非空且按 16 字节对齐）：实际 {} 字节",
            data.len()
        )));
    }

    let mut buf = Zeroizing::new(data.to_vec());
    let decryptor = Aes128CbcDec::new_from_slices(aes_key, aes_key)
        .map_err(|err| MediaError::AesDecryptFailed(format!("初始化 AES-128-CBC 失败：{err}")))?;
    let plain = decryptor
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| {
            MediaError::AesDecryptFailed(
                "表情 AES-128-CBC PKCS7 去填充失败（密钥不匹配或密文损坏）".to_owned(),
            )
        })?;

    let Some(format) = detect_plaintext_image_format(plain) else {
        return Err(MediaError::SampleVerificationFailed(
            "表情 AES-128-CBC 解密明文未命中 JPEG/PNG/GIF/BMP/WebP/WxAM 有效魔数头".to_owned(),
        ));
    };

    Ok((plain.to_vec(), format))
}

/// 使用加密表情样本验真 `EmoticonKeySpec`：仅当 `AES-128-CBC`（`key = iv`，`PKCS7`）
/// 解密明文命中合法图像魔数头时才绑定校验摘要。
pub fn verify_emoticon_key_with_sample(
    spec: &mut EmoticonKeySpec,
    sample_cipher: &[u8],
) -> Result<DetectedImageFormat, MediaError> {
    spec.verified_key_digest = None;
    let (_, format) = decrypt_cbc_raw_checked(sample_cipher, &spec.aes_key)
        .map_err(|err| MediaError::SampleVerificationFailed(err.to_string()))?;
    spec.verified_key_digest = Some(key_material_digest(&spec.aes_key));
    Ok(format)
}

/// 使用已通过样本验真的 `EmoticonKeySpec` 解密单个微信 4.x `AES-128-CBC` 自定义表情字节切片。
pub fn decrypt_emoticon_bytes(data: &[u8], key: &EmoticonKeySpec) -> Result<Vec<u8>, MediaError> {
    if !key.is_sample_verified() {
        return Err(MediaError::SampleVerificationFailed(
            "自定义表情密钥尚未通过样本魔数头校验，已拒绝解密".to_owned(),
        ));
    }
    let (plain, _) = decrypt_cbc_raw_checked(data, &key.aes_key)?;
    Ok(plain)
}

/// 从本机 `kvcomm` 目录提取 `code` 并结合 `wxid` 派生 `EmoticonKeySpec`，经样本魔数头验真后返回。
pub fn derive_and_verify_emoticon_key_from_kvcomm(
    kvcomm_dir: &Path,
    wxid: &str,
    sample_cipher: &[u8],
) -> Result<EmoticonKeySpec, MediaError> {
    let wxids = candidate_wxid_forms(wxid);
    if wxids.is_empty() {
        return Err(MediaError::KvcommParseFailed(
            "缺少有效的账号 wxid，无法派生表情密钥".to_owned(),
        ));
    }

    let ordered_codes = collect_kvcomm_codes_from_dir(kvcomm_dir)?;
    for code in ordered_codes {
        for candidate_wxid in &wxids {
            for mut candidate in EmoticonKeySpec::derive_candidates_from_code(code, candidate_wxid)
            {
                if verify_emoticon_key_with_sample(&mut candidate, sample_cipher).is_ok() {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(MediaError::SampleVerificationFailed(
        "已尝试 kvcomm 提取出的全部 code 派生候选，均未能将表情样本解密为合法图像魔数头".to_owned(),
    ))
}

/// 解析可选 `kvcomm` 目录与 `wxid` 并经表情样本验真 `EmoticonKeySpec`。
pub fn resolve_and_verify_emoticon_key(
    kvcomm_dir: Option<&Path>,
    wxid: Option<&str>,
    sample_cipher: &[u8],
) -> Result<EmoticonKeySpec, MediaError> {
    let Some(dir) = kvcomm_dir.filter(|p| p.is_dir()) else {
        return Err(MediaError::KvcommParseFailed(
            "未提供可用的 kvcomm 统计目录，无法派生表情密钥".to_owned(),
        ));
    };
    let Some(account_wxid) = wxid.filter(|w| !w.trim().is_empty()) else {
        return Err(MediaError::KvcommParseFailed(
            "未提供有效的账号 wxid，无法派生表情密钥".to_owned(),
        ));
    };
    derive_and_verify_emoticon_key_from_kvcomm(dir, account_wxid, sample_cipher)
}
