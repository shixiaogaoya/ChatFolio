//! `WxAM`（`wxgf`）容器拆包、外部可配置 `ffmpeg` 解帧与诚实缩略图降级。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::WXAM_HEADER_PREFIX;
use crate::cache::ensure_output_differs_from_input;
use crate::error::MediaError;
use crate::{DecodeOutcome, MediaKind};

const MIN_WXAM_CONTAINER_LEN: usize = 16;
const FFMPEG_DECODE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FFMPEG_STDERR_BYTES: u64 = 64 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `WxAM` 解帧导出目标格式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WxamOutputFormat {
    #[default]
    Jpeg,
    Png,
}

impl WxamOutputFormat {
    /// 返回目标图片文件扩展名（不含点号）。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }
}

/// `WxAM` 解码配置（仅接受外部显式传入的本机 `ffmpeg` 路径，绝不联网拉取）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WxamDecodeOptions {
    /// 可选本机 `ffmpeg` 可执行文件路径。
    pub ffmpeg_path: Option<PathBuf>,
    /// 无法解帧时回退的既有缩略图路径。
    pub thumbnail_path: Option<PathBuf>,
    /// 目标导出图像格式（默认 JPEG）。
    pub output_format: WxamOutputFormat,
}

impl WxamDecodeOptions {
    /// 构造默认仅配置缩略图回退、不启用 `ffmpeg` 的选项。
    #[must_use]
    pub fn fallback_only(thumbnail_path: Option<PathBuf>) -> Self {
        Self {
            ffmpeg_path: None,
            thumbnail_path,
            output_format: WxamOutputFormat::Jpeg,
        }
    }
}

/// 校验 `wxgf` 容器魔数与边界，提取内部 `HEVC` Annex-B 裸流切片。
pub fn extract_wxam_hevc_annex_b(data: &[u8]) -> Result<&[u8], MediaError> {
    if data.len() < MIN_WXAM_CONTAINER_LEN {
        return Err(MediaError::InvalidWxamHeader(format!(
            "WxAM 容器过短：{} 字节（至少需要 {MIN_WXAM_CONTAINER_LEN} 字节）",
            data.len()
        )));
    }
    if &data[..WXAM_HEADER_PREFIX.len()] != WXAM_HEADER_PREFIX {
        return Err(MediaError::InvalidWxamHeader(
            "缺少 wxgf 魔数前缀".to_owned(),
        ));
    }

    // 1. 优先识别显式 `[wxgf][version/flags][offset u32 LE][len u32 LE]` 偏移表。
    let maybe_offset = usize::try_from(u32::from_le_bytes([data[8], data[9], data[10], data[11]]))
        .unwrap_or(usize::MAX);
    let maybe_len = usize::try_from(u32::from_le_bytes([data[12], data[13], data[14], data[15]]))
        .unwrap_or(usize::MAX);

    if maybe_offset >= MIN_WXAM_CONTAINER_LEN
        && let Some(end) = maybe_offset.checked_add(maybe_len)
        && end <= data.len()
        && maybe_len >= 6
        && starts_with_valid_hevc_nal(&data[maybe_offset..end])
    {
        return Ok(&data[maybe_offset..end]);
    }

    // 2. 扫描容器内 HEVC Annex-B 起始码（优先 VPS/SPS/PPS，其次 IDR/CRA 等图像 NALU）。
    if let Some(start) = find_hevc_annex_b_start(data, 4) {
        return Ok(&data[start..]);
    }

    Err(MediaError::InvalidWxamHeader(
        "未在 wxgf 容器中定位到有效的 HEVC Annex-B NALU 码流".to_owned(),
    ))
}

fn starts_with_valid_hevc_nal(slice: &[u8]) -> bool {
    if slice.starts_with(&[0x00, 0x00, 0x00, 0x01]) && slice.len() >= 10 {
        return is_valid_hevc_nal_header(slice[4], slice[5]);
    }
    if slice.starts_with(&[0x00, 0x00, 0x01]) && slice.len() >= 9 {
        return is_valid_hevc_nal_header(slice[3], slice[4]);
    }
    false
}

fn find_hevc_annex_b_start(data: &[u8], min_offset: usize) -> Option<usize> {
    let mut first_vcl_match = None;
    let mut idx = min_offset;

    while idx + 6 <= data.len() {
        let sc_len = if idx + 4 < data.len()
            && data[idx] == 0x00
            && data[idx + 1] == 0x00
            && data[idx + 2] == 0x00
            && data[idx + 3] == 0x01
        {
            4
        } else if data[idx] == 0x00 && data[idx + 1] == 0x00 && data[idx + 2] == 0x01 {
            3
        } else {
            idx += 1;
            continue;
        };

        let hdr_pos = idx + sc_len;
        if hdr_pos + 6 <= data.len() && is_valid_hevc_nal_header(data[hdr_pos], data[hdr_pos + 1]) {
            let nal_type = (data[hdr_pos] >> 1) & 0x3F;
            if matches!(nal_type, 32..=34) {
                return Some(idx);
            }
            if first_vcl_match.is_none() && matches!(nal_type, 0..=9 | 16..=21 | 35 | 39 | 40) {
                first_vcl_match = Some(idx);
            }
        }
        idx += sc_len;
    }

    first_vcl_match
}

const fn is_valid_hevc_nal_header(b0: u8, b1: u8) -> bool {
    // HEVC NALU 头：forbidden_zero_bit == 0 且 nuh_temporal_id_plus1 != 0。
    let forbidden_zero = (b0 & 0x80) == 0;
    let nal_type = (b0 >> 1) & 0x3F;
    let temporal_id_plus1 = b1 & 0x07;
    forbidden_zero && temporal_id_plus1 != 0 && nal_type <= 40
}

fn fallback_outcome(options: &WxamDecodeOptions, reason: String) -> DecodeOutcome {
    DecodeOutcome::FallbackThumbnail {
        thumbnail_path: options
            .thumbnail_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        reason,
    }
}

/// 将内存中的 `WxAM`（`wxgf`）字节流拆包并在有可用本机 `ffmpeg` 时解帧写入目标文件；
/// 缺少 `ffmpeg`、头结构异常或 `ffmpeg` 失败时严格返回 `FallbackThumbnail`。
pub fn decode_wxam_bytes_to_file(
    wxam_bytes: &[u8],
    output: &Path,
    options: &WxamDecodeOptions,
) -> Result<DecodeOutcome, MediaError> {
    decode_wxam_bytes_to_file_with_timeout(wxam_bytes, output, options, FFMPEG_DECODE_TIMEOUT)
}

pub(crate) fn decode_wxam_bytes_to_file_with_timeout(
    wxam_bytes: &[u8],
    output: &Path,
    options: &WxamDecodeOptions,
    timeout: Duration,
) -> Result<DecodeOutcome, MediaError> {
    let hevc_stream = match extract_wxam_hevc_annex_b(wxam_bytes) {
        Ok(stream) => stream,
        Err(err) => {
            return Ok(fallback_outcome(
                options,
                format!("WxAM 容器头或 HEVC 码流异常：{err}"),
            ));
        }
    };

    let Some(ffmpeg_path) = options.ffmpeg_path.as_deref() else {
        return Ok(fallback_outcome(
            options,
            "未配置本机 ffmpeg 可执行路径，已诚实回退缩略图".to_owned(),
        ));
    };

    if !ffmpeg_path.is_file() {
        return Ok(fallback_outcome(
            options,
            format!(
                "未找到配置的本机 ffmpeg 可执行文件：{}",
                ffmpeg_path.display()
            ),
        ));
    }

    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| MediaError::io(format!("创建输出目录 {}", parent.display()), &err))?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_hevc = parent.join(format!(".wxam_{pid}_{seq}.hevc"));
    let tmp_out = parent.join(format!(
        ".wxam_{pid}_{seq}.{}",
        options.output_format.extension()
    ));

    if let Err(err) = fs::write(&tmp_hevc, hevc_stream) {
        let _ = fs::remove_file(&tmp_hevc);
        return Err(MediaError::io(
            format!("写入临时 HEVC 码流 {}", tmp_hevc.display()),
            &err,
        ));
    }

    let run_result = run_ffmpeg_with_timeout(ffmpeg_path, &tmp_hevc, &tmp_out, timeout);
    let _ = fs::remove_file(&tmp_hevc);

    let (status, stderr_msg) = match run_result {
        Ok(FfmpegRunOutcome::Exited { status, stderr }) => (status, stderr),
        Ok(FfmpegRunOutcome::TimedOut) => {
            let _ = fs::remove_file(&tmp_out);
            return Ok(fallback_outcome(
                options,
                format!(
                    "ffmpeg 解帧 WxAM 超时（超过 {} ms），已终止子进程并回退缩略图",
                    timeout.as_millis()
                ),
            ));
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_out);
            return Ok(fallback_outcome(
                options,
                format!("启动本机 ffmpeg 进程失败：{err}"),
            ));
        }
    };

    if !status.success() {
        let _ = fs::remove_file(&tmp_out);
        let detail = if stderr_msg.is_empty() {
            format!("退出码 {:?}", status.code())
        } else {
            stderr_msg
        };
        return Ok(fallback_outcome(
            options,
            format!("ffmpeg 解帧 WxAM 失败：{detail}"),
        ));
    }

    let out_len = fs::metadata(&tmp_out).map_or(0, |m| m.len());
    if out_len == 0 {
        let _ = fs::remove_file(&tmp_out);
        return Ok(fallback_outcome(
            options,
            "ffmpeg 未产出有效图像帧，已回退缩略图".to_owned(),
        ));
    }

    if let Err(err) = fs::rename(&tmp_out, output) {
        let _ = fs::remove_file(&tmp_out);
        return Err(MediaError::io(
            format!("原子落盘 WxAM 解帧产物 {}", output.display()),
            &err,
        ));
    }

    Ok(DecodeOutcome::Decoded {
        kind: MediaKind::WxamHevcImage,
        output_path: output.to_string_lossy().into_owned(),
    })
}

enum FfmpegRunOutcome {
    Exited {
        status: std::process::ExitStatus,
        stderr: String,
    },
    TimedOut,
}

fn run_ffmpeg_with_timeout(
    ffmpeg_path: &Path,
    tmp_hevc: &Path,
    tmp_out: &Path,
    timeout: Duration,
) -> std::io::Result<FfmpegRunOutcome> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.arg("-y")
        .arg("-loglevel")
        .arg("error")
        .arg("-f")
        .arg("hevc")
        .arg("-i")
        .arg(tmp_hevc)
        .arg("-frames:v")
        .arg("1")
        .arg(tmp_out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW_FLAG);
    }

    let mut child = cmd.spawn()?;
    let stderr_handle = child.stderr.take().map(|pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.take(MAX_FFMPEG_STDERR_BYTES).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_owned()
        })
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = stderr_handle
                    .and_then(|handle| handle.join().ok())
                    .unwrap_or_default();
                return Ok(FfmpegRunOutcome::Exited { status, stderr });
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(FfmpegRunOutcome::TimedOut);
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        }
    }
}

/// 从本地路径只读读取 `WxAM`（`wxgf`）原图并解帧；原图缺失、缺 `ffmpeg` 或头异常时返回 `FallbackThumbnail`。
pub fn decode_wxam_file(
    input: &Path,
    output: &Path,
    options: &WxamDecodeOptions,
) -> Result<DecodeOutcome, MediaError> {
    ensure_output_differs_from_input(input, output)?;
    if !input.is_file() {
        return Ok(fallback_outcome(
            options,
            format!(
                "WxAM 原图文件不存在或已被微信清理：{}",
                input.display()
            ),
        ));
    }

    let Ok(bytes) = fs::read(input) else {
        return Ok(fallback_outcome(
            options,
            format!("无法读取 WxAM 原图文件：{}", input.display()),
        ));
    };

    decode_wxam_bytes_to_file(&bytes, output, options)
}
