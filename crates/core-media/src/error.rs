//! `core-media` 错误类型定义。

use core::fmt;

/// 媒体离线解码、容器校验与账号缓存操作错误类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    /// 本地文件系统只读读取或原子写入 I/O 失败。
    Io { context: String, message: String },
    /// V1 单字节异或图片头无法识别为已知图像魔数。
    InvalidV1XorHeader,
    /// 动态 `V2` 图片容器头结构、长度或边界非法。
    InvalidV2Container(String),
    /// 未提供可用 `V2` 图片密钥（缺少 `kvcomm` 与离线 `KeySet` 兜底）。
    MissingV2Key(String),
    /// `V2` 图片密钥尚未通过账号样本魔数校验，拒绝批量解密。
    UnverifiedV2Key,
    /// `V2` 样本解密未命中合法图像魔数头。
    SampleVerificationFailed(String),
    /// `AES-128-ECB` 解密或 `PKCS7` 去填充失败。
    AesDecryptFailed(String),
    /// 解析 `kvcomm` `key_*.statistic` 文件失败。
    KvcommParseFailed(String),
    /// `WxAM`（`wxgf`）容器头或内部 `HEVC` 码流结构异常。
    InvalidWxamHeader(String),
    /// `SILK v3` 语音头魔数非法。
    InvalidSilkHeader,
    /// `SILK v3` 分包数据截断或结构非法。
    InvalidSilkStream(String),
    /// 底层 C `SILK` 解码器返回错误码。
    SilkDecodeFailed { code: i32 },
    /// 底层 C `SILK` 编码器返回错误码（测试合成向量用）。
    SilkEncodeFailed { code: i32 },
    /// 账号缓存目录标识非法（如空串或包含路径穿越片段）。
    InvalidCacheAccountId(String),
    /// 账号媒体缓存键非法（必须为 `<64位小写hex>.<jpg|png|gif|webp|bmp|wav>`）。
    InvalidCacheKey(String),
    /// 账号媒体缓存目录下不存在指定缓存文件。
    CachedMediaNotFound(String),
    /// 解码结果超出标准容器容量上限（如 4 GiB `WAV` RIFF 限制）。
    OutputTooLarge(String),
    /// 解码输出路径与只读输入源文件路径冲突，拒绝覆盖原文件。
    OutputConflictsWithSource {
        input_path: String,
        output_path: String,
    },
}

impl MediaError {
    /// 构造带上下文描述的 I/O 错误。
    #[must_use]
    pub fn io(context: impl Into<String>, err: &std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, message } => write!(f, "媒体 I/O 失败（{context}）：{message}"),
            Self::InvalidV1XorHeader => {
                write!(f, "未能从文件头探测到有效 V1 XOR 图像魔数（JPEG/PNG/GIF/BMP/WebP/wxgf）")
            }
            Self::InvalidV2Container(detail) => write!(f, "动态 V2 容器格式非法：{detail}"),
            Self::MissingV2Key(detail) => write!(f, "缺少可用的 V2 图片密钥：{detail}"),
            Self::UnverifiedV2Key => {
                write!(f, "V2 图片密钥尚未通过真实样本魔数头校验，已拒绝批量解密")
            }
            Self::SampleVerificationFailed(detail) => {
                write!(f, "V2 图片样本魔数头先验校验失败：{detail}")
            }
            Self::AesDecryptFailed(detail) => write!(f, "V2 AES-128-ECB 解密失败：{detail}"),
            Self::KvcommParseFailed(detail) => write!(f, "kvcomm 统计文件解析失败：{detail}"),
            Self::InvalidWxamHeader(detail) => write!(f, "WxAM (wxgf) 容器解析失败：{detail}"),
            Self::InvalidSilkHeader => write!(f, "SILK v3 语音魔数头非法"),
            Self::InvalidSilkStream(detail) => write!(f, "SILK v3 分包流非法：{detail}"),
            Self::SilkDecodeFailed { code } => {
                write!(f, "SILK v3 C 解码器返回错误码：{code}")
            }
            Self::SilkEncodeFailed { code } => {
                write!(f, "SILK v3 C 编码器返回错误码：{code}")
            }
            Self::InvalidCacheAccountId(id) => {
                write!(f, "非法的账号缓存目录标识：{id}")
            }
            Self::InvalidCacheKey(key) => {
                write!(f, "非法的账号媒体缓存键：{key}")
            }
            Self::CachedMediaNotFound(key) => {
                write!(f, "账号缓存中未找到媒体文件：{key}")
            }
            Self::OutputTooLarge(detail) => write!(f, "输出数据超出容器尺寸上限：{detail}"),
            Self::OutputConflictsWithSource {
                input_path,
                output_path,
            } => write!(
                f,
                "解码输出路径与输入源冲突，拒绝覆盖原文件：input={input_path}, output={output_path}"
            ),
        }
    }
}

impl std::error::Error for MediaError {}
