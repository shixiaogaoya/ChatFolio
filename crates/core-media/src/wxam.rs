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
    Gif,
    Webp,
}

impl WxamOutputFormat {
    /// 返回目标图片文件扩展名（不含点号）。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    /// 返回当前格式是否支持多帧动画编码输出。
    #[must_use]
    pub const fn is_animated_capable(self) -> bool {
        matches!(self, Self::Gif | Self::Webp)
    }
}

/// `WxAM` 解码配置（仅接受外部显式传入的本机 `ffmpeg` 路径，绝不联网拉取）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WxamDecodeOptions {
    /// 可选本机 `ffmpeg` 可执行文件路径。
    pub ffmpeg_path: Option<PathBuf>,
    /// 无法解帧时回退的既有缩略图路径。
    pub thumbnail_path: Option<PathBuf>,
    /// 静态目标导出图像格式（默认 JPEG）。
    pub output_format: WxamOutputFormat,
    /// 检测到多帧 `HEVC` 码流时使用的动图输出格式（`None` 表示始终只解单帧）。
    pub animated_output_format: Option<WxamOutputFormat>,
    /// 动图解帧最大输出帧数上限（防止超长异常码流耗尽资源）。
    pub max_frames: Option<u32>,
}

impl WxamDecodeOptions {
    /// 构造默认仅配置缩略图回退、不启用 `ffmpeg` 的选项。
    #[must_use]
    pub fn fallback_only(thumbnail_path: Option<PathBuf>) -> Self {
        Self {
            ffmpeg_path: None,
            thumbnail_path,
            output_format: WxamOutputFormat::Jpeg,
            animated_output_format: None,
            max_frames: None,
        }
    }

    /// 构造适用于自定义表情的解码配置（单帧输出 PNG、多帧自动解码为上限 300 帧 GIF）。
    #[must_use]
    pub fn for_emoji(ffmpeg_path: Option<PathBuf>, thumbnail_path: Option<PathBuf>) -> Self {
        Self {
            ffmpeg_path,
            thumbnail_path,
            output_format: WxamOutputFormat::Png,
            animated_output_format: Some(WxamOutputFormat::Gif),
            max_frames: Some(300),
        }
    }
}

/// 统计 `HEVC` Annex-B 裸流中的有效编码帧数量。
///
/// 按 `VCL` 切片 NALU（`nal_type` `0..=9` 与 `16..=21`）且 `first_slice_segment_in_pic_flag == 1`
/// 计数；若检测到 `VCL` 切片但标志位缺失，按至少 1 帧处理。
#[must_use]
pub fn count_hevc_annex_b_frames(hevc_stream: &[u8]) -> usize {
    let mut pic_starts = 0_usize;
    let mut any_vcl = 0_usize;
    let mut idx = 0_usize;

    while idx + 6 <= hevc_stream.len() {
        let sc_len = if idx + 4 < hevc_stream.len()
            && hevc_stream[idx] == 0x00
            && hevc_stream[idx + 1] == 0x00
            && hevc_stream[idx + 2] == 0x00
            && hevc_stream[idx + 3] == 0x01
        {
            4
        } else if hevc_stream[idx] == 0x00
            && hevc_stream[idx + 1] == 0x00
            && hevc_stream[idx + 2] == 0x01
        {
            3
        } else {
            idx += 1;
            continue;
        };

        let hdr_pos = idx + sc_len;
        if hdr_pos + 3 <= hevc_stream.len()
            && is_valid_hevc_nal_header(hevc_stream[hdr_pos], hevc_stream[hdr_pos + 1])
        {
            let nal_type = (hevc_stream[hdr_pos] >> 1) & 0x3F;
            if matches!(nal_type, 0..=9 | 16..=21) {
                any_vcl = any_vcl.saturating_add(1);
                if (hevc_stream[hdr_pos + 2] & 0x80) != 0 {
                    pic_starts = pic_starts.saturating_add(1);
                }
            }
        }
        idx += sc_len;
    }

    if pic_starts > 0 {
        pic_starts
    } else {
        usize::from(any_vcl > 0)
    }
}

/// 判断 `WxAM`（`wxgf`）容器内部是否包含多帧 `HEVC` 动画码流。
#[must_use]
pub fn is_wxam_animated(wxam_bytes: &[u8]) -> bool {
    extract_wxam_hevc_annex_b(wxam_bytes).is_ok_and(|stream| count_hevc_annex_b_frames(stream) > 1)
}

/// 根据 `WxAM` 实际帧数与配置选项计算最终输出格式：
/// 仅当输入为多帧且配置了 `animated_output_format` 时采用动图格式，否则返回静态 `output_format`。
#[must_use]
pub fn effective_wxam_output_format(
    wxam_bytes: &[u8],
    options: &WxamDecodeOptions,
) -> WxamOutputFormat {
    if let Some(anim_fmt) = options.animated_output_format
        && is_wxam_animated(wxam_bytes)
    {
        anim_fmt
    } else {
        options.output_format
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

    let is_animated = options.animated_output_format.is_some()
        && count_hevc_annex_b_frames(hevc_stream) > 1;
    let target_fmt = if is_animated {
        options
            .animated_output_format
            .unwrap_or(options.output_format)
    } else {
        options.output_format
    };

    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| MediaError::io(format!("创建输出目录 {}", parent.display()), &err))?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_hevc = parent.join(format!(".wxam_{pid}_{seq}.hevc"));
    let tmp_out = parent.join(format!(".wxam_{pid}_{seq}.{}", target_fmt.extension()));

    if let Err(err) = fs::write(&tmp_hevc, hevc_stream) {
        let _ = fs::remove_file(&tmp_hevc);
        return Err(MediaError::io(
            format!("写入临时 HEVC 码流 {}", tmp_hevc.display()),
            &err,
        ));
    }

    let run_result = run_wxam_ffmpeg(
        ffmpeg_path,
        &tmp_hevc,
        &tmp_out,
        timeout,
        target_fmt,
        is_animated,
        options.max_frames,
    );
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

    finalize_wxam_ffmpeg_output(output, &tmp_out, status, &stderr_msg, options)
}

fn finalize_wxam_ffmpeg_output(
    output: &Path,
    tmp_out: &Path,
    status: std::process::ExitStatus,
    stderr_msg: &str,
    options: &WxamDecodeOptions,
) -> Result<DecodeOutcome, MediaError> {
    if !status.success() {
        let _ = fs::remove_file(tmp_out);
        let detail = if stderr_msg.is_empty() {
            format!("退出码 {:?}", status.code())
        } else {
            stderr_msg.to_owned()
        };
        return Ok(fallback_outcome(
            options,
            format!("ffmpeg 解帧 WxAM 失败：{detail}"),
        ));
    }

    let out_len = fs::metadata(tmp_out).map_or(0, |m| m.len());
    if out_len == 0 {
        let _ = fs::remove_file(tmp_out);
        return Ok(fallback_outcome(
            options,
            "ffmpeg 未产出有效图像帧，已回退缩略图".to_owned(),
        ));
    }

    if let Err(err) = fs::rename(tmp_out, output) {
        let _ = fs::remove_file(tmp_out);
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

fn run_wxam_ffmpeg(
    ffmpeg_path: &Path,
    tmp_hevc: &Path,
    tmp_out: &Path,
    timeout: Duration,
    target_fmt: WxamOutputFormat,
    is_animated: bool,
    max_frames: Option<u32>,
) -> std::io::Result<FfmpegRunOutcome> {
    if is_animated && target_fmt == WxamOutputFormat::Gif {
        let palette_res = run_ffmpeg_with_timeout(
            ffmpeg_path,
            tmp_hevc,
            tmp_out,
            timeout,
            target_fmt,
            true,
            max_frames,
            true,
        )?;
        match palette_res {
            FfmpegRunOutcome::Exited { status, stderr } => {
                if status.success() {
                    return Ok(FfmpegRunOutcome::Exited { status, stderr });
                }
                let _ = fs::remove_file(tmp_out);
                return run_ffmpeg_with_timeout(
                    ffmpeg_path,
                    tmp_hevc,
                    tmp_out,
                    timeout,
                    target_fmt,
                    true,
                    max_frames,
                    false,
                );
            }
            FfmpegRunOutcome::TimedOut => return Ok(FfmpegRunOutcome::TimedOut),
        }
    }

    run_ffmpeg_with_timeout(
        ffmpeg_path,
        tmp_hevc,
        tmp_out,
        timeout,
        target_fmt,
        is_animated,
        max_frames,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_ffmpeg_with_timeout(
    ffmpeg_path: &Path,
    tmp_hevc: &Path,
    tmp_out: &Path,
    timeout: Duration,
    target_fmt: WxamOutputFormat,
    is_animated: bool,
    max_frames: Option<u32>,
    use_gif_palette: bool,
) -> std::io::Result<FfmpegRunOutcome> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.arg("-y")
        .arg("-loglevel")
        .arg("error")
        .arg("-f")
        .arg("hevc")
        .arg("-i")
        .arg(tmp_hevc);

    if is_animated {
        if use_gif_palette && target_fmt == WxamOutputFormat::Gif {
            cmd.arg("-vf")
                .arg("split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse");
        }
        if matches!(target_fmt, WxamOutputFormat::Gif | WxamOutputFormat::Webp) {
            cmd.arg("-loop").arg("0");
        }
        if let Some(limit) = max_frames.filter(|&n| n > 0) {
            cmd.arg("-frames:v").arg(limit.to_string());
        }
    } else {
        cmd.arg("-frames:v").arg("1");
    }

    cmd.arg(tmp_out)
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
