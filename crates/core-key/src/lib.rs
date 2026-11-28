//! 密钥获取契约、只读最小权限常量与严格脱敏密钥包装类型。

use core::fmt;
use memotrace_core_crypto::CryptoError;

/// 只读内存扫描允许申请的 Windows 进程访问掩码：
/// `PROCESS_QUERY_INFORMATION (0x0400) | PROCESS_VM_READ (0x0010)`。
pub const MIN_PROCESS_READ_ACCESS: u32 = 0x0400 | 0x0010;

/// 32 字节主密钥长度（64 位十六进制字符）。
pub const MASTER_KEY_BYTES: usize = 32;

/// 严格脱敏的 32 字节主密钥包装类型。
///
/// 无论通过 `Debug` 还是 `Display` 输出，均绝不打印明文密钥字节。
#[derive(Clone, PartialEq, Eq)]
pub struct KeyHex {
    raw: [u8; MASTER_KEY_BYTES],
    fingerprint_prefix: [u8; 4],
}

impl KeyHex {
    /// 从 64 位十六进制字符串解析密钥，并生成用于日志展示的脱敏指纹前缀。
    pub fn from_hex(hex: &str) -> Result<Self, CryptoError> {
        let trimmed = hex.trim();
        let expected_hex_len = MASTER_KEY_BYTES * 2;
        if trimmed.len() != expected_hex_len {
            return Err(CryptoError::InvalidKeyLength {
                expected: MASTER_KEY_BYTES,
                actual: trimmed.len() / 2,
            });
        }

        let mut raw = [0_u8; MASTER_KEY_BYTES];
        let (chunks, _) = trimmed.as_bytes().as_chunks::<2>();
        for (idx, pair) in chunks.iter().enumerate() {
            let hi = decode_hex_nibble(pair[0])?;
            let lo = decode_hex_nibble(pair[1])?;
            raw[idx] = (hi << 4) | lo;
        }

        // M0 骨架阶段先用轻量化可逆混洗占位指纹，后续引入 SHA-256 前 8 位替换。
        let fingerprint_prefix = [
            raw[0] ^ raw[16],
            raw[1] ^ raw[17],
            raw[2] ^ raw[18],
            raw[3] ^ raw[19],
        ];
        Ok(Self {
            raw,
            fingerprint_prefix,
        })
    }

    /// 返回不可逆的 8 位十六进制脱敏标识，用于界面或日志排障。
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

    /// 仅在内存解密阶段显式借用原始密钥字节。
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; MASTER_KEY_BYTES] {
        &self.raw
    }
}

impl fmt::Debug for KeyHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyHex([REDACTED; {}])", self.redacted_tag())
    }
}

impl fmt::Display for KeyHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED; {}]", self.redacted_tag())
    }
}

const fn decode_hex_nibble(byte: u8) -> Result<u8, CryptoError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CryptoError::InvalidKeyLength {
            expected: MASTER_KEY_BYTES,
            actual: 0,
        }),
    }
}

/// 外部 `providers/` 扩展清单结构（对应 `provider.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub executable: String,
    pub requires_admin: bool,
    pub timeout_sec: u64,
}

/// 传给外部 `KeyProvider` 标准输入的请求上下文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRequest {
    pub schema_version: u32,
    pub wxid: String,
    pub account_dir: String,
    pub sample_db: String,
    pub wechat_version: String,
}

/// 外部 `KeyProvider` 标准输出响应模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyResponse {
    pub ok: bool,
    pub key: Option<KeyHex>,
    pub error_code: Option<String>,
    pub message: String,
}

/// 统一密钥提供器抽象（只读扫描 / 手动导入 / 外部 CLI 协议）。
pub trait KeyProvider {
    /// 返回提供器标识。
    fn provider_id(&self) -> &str;

    /// 获取并完成真实数据库首页校验后的主密钥。
    fn acquire_verified_key(&self, request: &KeyRequest) -> Result<KeyHex, CryptoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_hex_never_leaks_plaintext_in_debug_or_display() {
        let synthetic_hex = "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
        let Ok(key) = KeyHex::from_hex(synthetic_hex) else {
            panic!("synthetic hex must parse");
        };

        let dbg = format!("{key:?}");
        let disp = format!("{key}");
        assert!(!dbg.contains("001122334455"));
        assert!(!disp.contains("89abcdef"));
        assert!(dbg.contains("REDACTED"));
        assert!(disp.starts_with("[REDACTED; fp:"));
    }

    #[test]
    fn process_access_mask_excludes_write_or_all_access() {
        const PROCESS_ALL_ACCESS: u32 = 0x001F_0FFF;
        assert_eq!(MIN_PROCESS_READ_ACCESS, 0x0410);
        assert_ne!(MIN_PROCESS_READ_ACCESS, PROCESS_ALL_ACCESS);
    }
}
