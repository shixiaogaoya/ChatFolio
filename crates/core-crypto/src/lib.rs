//! `SQLCipher` 4 加密参数常量、错误定义与首页校验抽象。

use core::fmt;

/// `SQLCipher` 4 默认分页大小（字节）。
pub const SQLCIPHER4_PAGE_SIZE: usize = 4096;

/// `SQLCipher` 4 文件头盐值长度（字节）。
pub const SALT_SIZE: usize = 16;

/// `SQLCipher` 4 PBKDF2-HMAC-SHA512 迭代轮数。
pub const PBKDF2_ROUNDS: u32 = 256_000;

/// `SQLCipher` 4 每页末尾保留区字节数（16B IV + 64B HMAC-SHA512）。
pub const RESERVE_SIZE: usize = 80;

/// 解密后明文 SQLite 必须写回的标准文件头魔数。
pub const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// 加解密核心错误类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// 文件尺寸小于单页最小要求或非页对齐。
    InvalidPageLayout { actual_bytes: usize },
    /// 首页 HMAC-SHA512 校验失败，说明密钥不匹配或文件已损坏。
    HmacMismatch,
    /// 输入密钥格式或长度非法。
    InvalidKeyLength { expected: usize, actual: usize },
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPageLayout { actual_bytes } => {
                write!(f, "数据库页布局非法，实际字节数：{actual_bytes}")
            }
            Self::HmacMismatch => write!(f, "数据库首页 HMAC 校验失败，密钥不匹配"),
            Self::InvalidKeyLength { expected, actual } => {
                write!(f, "主密钥长度非法：期望 {expected} 字节，实际 {actual} 字节")
            }
        }
    }
}

impl std::error::Error for CryptoError {}

/// 数据库首页密钥校验状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerifyStatus {
    /// 已通过数据库真实首页 HMAC-SHA512 校验。
    Verified,
    /// 未通过校验。
    Rejected,
}

/// 校验第一页缓冲区是否满足 `SQLCipher` 4 最小页面尺寸要求。
pub const fn validate_first_page_len(page_len: usize) -> Result<(), CryptoError> {
    if page_len < SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: page_len,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlcipher4_constants_match_wechat4_spec() {
        assert_eq!(SQLCIPHER4_PAGE_SIZE, 4096);
        assert_eq!(SALT_SIZE, 16);
        assert_eq!(PBKDF2_ROUNDS, 256_000);
        assert_eq!(RESERVE_SIZE, 80);
        assert_eq!(SQLITE_HEADER_MAGIC.len(), 16);
    }

    #[test]
    fn reject_short_first_page() {
        let err = validate_first_page_len(512);
        assert_eq!(
            err,
            Err(CryptoError::InvalidPageLayout { actual_bytes: 512 })
        );
        assert_eq!(validate_first_page_len(SQLCIPHER4_PAGE_SIZE), Ok(()));
    }
}
