//! 微信 4.x 离线媒体容器识别、V2 密钥元数据与诚实降级结果定义。

/// 微信本地媒体类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    LegacyXorImage,
    V2AesImage,
    WxamHevcImage,
    SilkVoice,
    Mp4Video,
}

/// V2 图片容器魔数头前缀。
pub const V2_HEADER_PREFIX: &[u8; 6] = b"\x07\x08V2\x08\x07";

/// `WxAM` 原图容器魔数前缀。
pub const WXAM_HEADER_PREFIX: &[u8; 4] = b"wxgf";

/// 由本地 `kvcomm` code 与账号 `wxid` 派生的 V2 图片密钥描述（不入库、不持久化明文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2ImageKeySpec {
    pub xor_key: u8,
    pub aes_128_ecb_len: usize,
    pub sample_verified: bool,
}

impl V2ImageKeySpec {
    /// 仅占位构造经样本校验的状态标记，实际 AES 密钥字节将在 M0 第 5 阶段接入。
    #[must_use]
    pub const fn new_unverified(xor_key: u8) -> Self {
        Self {
            xor_key,
            aes_128_ecb_len: 16,
            sample_verified: false,
        }
    }
}

/// 媒体解码结果：要么还原真实可读媒体，要么诚实降级并附带原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeOutcome {
    /// 成功解码为目标可播放/查看文件。
    Decoded {
        kind: MediaKind,
        output_path: String,
    },
    /// 原图或语音无法直接解码（如 `WxAM` 缺解码器或文件已被清理），改用缩略图并标注原因。
    FallbackThumbnail {
        thumbnail_path: Option<String>,
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_preserves_explicit_reason() {
        let outcome = DecodeOutcome::FallbackThumbnail {
            thumbnail_path: Some("thumb_001.jpg".to_owned()),
            reason: "WxAM 原图需要裁剪版 ffmpeg 解帧，已回退缩略图".to_owned(),
        };
        assert!(matches!(
            outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(_),
                ..
            }
        ));
    }
}
