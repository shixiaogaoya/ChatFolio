#![allow(unsafe_code)]
//! 隔离的 `SILK v3` C SDK FFI 封装模块。
//!
//! 本模块是 `crates/core-media` 内唯一允许使用 `unsafe` 的隔离边界。

use std::ffi::c_void;
use std::os::raw::{c_int, c_short, c_uchar};

use crate::error::MediaError;

const MAX_API_FS_HZ: i32 = 48_000;
const MAX_FRAME_LENGTH_MS: i32 = 60;
const MAX_INPUT_FRAMES: usize = 5;
#[cfg(test)]
const MAX_BYTES_PER_FRAME: usize = 250;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct SkpSilkSdkDecControlStruct {
    api_sample_rate: c_int,
    frame_size: c_int,
    frames_per_packet: c_int,
    more_internal_decoder_frames: c_int,
    inband_fec_offset: c_int,
}

#[cfg(test)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct SkpSilkSdkEncControlStruct {
    api_sample_rate: c_int,
    max_internal_sample_rate: c_int,
    packet_size: c_int,
    bit_rate: c_int,
    packet_loss_percentage: c_int,
    complexity: c_int,
    use_inband_fec: c_int,
    use_dtx: c_int,
}

unsafe extern "C" {
    fn SKP_Silk_SDK_Get_Decoder_Size(dec_size_bytes: *mut c_int) -> c_int;
    fn SKP_Silk_SDK_InitDecoder(dec_state: *mut c_void) -> c_int;
    fn SKP_Silk_SDK_Decode(
        dec_state: *mut c_void,
        dec_control: *mut SkpSilkSdkDecControlStruct,
        lost_flag: c_int,
        in_data: *const c_uchar,
        n_bytes_in: c_int,
        samples_out: *mut c_short,
        n_samples_out: *mut c_short,
    ) -> c_int;

    #[cfg(test)]
    fn SKP_Silk_SDK_Get_Encoder_Size(enc_size_bytes: *mut c_int) -> c_int;
    #[cfg(test)]
    fn SKP_Silk_SDK_InitEncoder(
        enc_state: *mut c_void,
        enc_status: *mut SkpSilkSdkEncControlStruct,
    ) -> c_int;
    #[cfg(test)]
    fn SKP_Silk_SDK_Encode(
        enc_state: *mut c_void,
        enc_control: *const SkpSilkSdkEncControlStruct,
        samples_in: *const c_short,
        n_samples_in: c_int,
        out_data: *mut c_uchar,
        n_bytes_out: *mut c_short,
    ) -> c_int;
}

/// 安全的 `SILK v3` 状态机解码器包装（底层状态以 `u64` 缓冲满足 C 对齐要求）。
pub(crate) struct SilkDecoder {
    state: Vec<u64>,
    control: SkpSilkSdkDecControlStruct,
    scratch: Vec<i16>,
}

impl SilkDecoder {
    /// 初始化输出采样率为 `sample_rate_hz` 的 `SILK v3` 解码器实例。
    pub(crate) fn new(sample_rate_hz: i32) -> Result<Self, MediaError> {
        let mut dec_size_bytes: c_int = 0;
        // SAFETY: `&raw mut dec_size_bytes` 指向有效可写 `c_int`，C 函数仅写入状态字节数。
        let size_ret = unsafe { SKP_Silk_SDK_Get_Decoder_Size(&raw mut dec_size_bytes) };
        if size_ret != 0 || dec_size_bytes <= 0 {
            return Err(MediaError::SilkDecodeFailed { code: size_ret });
        }

        let size_usize = usize::try_from(dec_size_bytes)
            .map_err(|_| MediaError::SilkDecodeFailed { code: size_ret })?;
        let words = size_usize.div_ceil(size_of::<u64>());
        let mut state = vec![0_u64; words];

        // SAFETY: `state` 长度已按 `SKP_Silk_SDK_Get_Decoder_Size` 返回值向上对齐分配，
        // `u64` 元素保证 8 字节对齐满足 C 解码器状态结构体对齐需求。
        let init_ret = unsafe { SKP_Silk_SDK_InitDecoder(state.as_mut_ptr().cast::<c_void>()) };
        if init_ret != 0 {
            return Err(MediaError::SilkDecodeFailed { code: init_ret });
        }

        let max_frame_samples = usize::try_from((MAX_FRAME_LENGTH_MS * MAX_API_FS_HZ) / 1000)
            .map_err(|_| MediaError::SilkDecodeFailed { code: -1 })?;

        Ok(Self {
            state,
            control: SkpSilkSdkDecControlStruct {
                api_sample_rate: sample_rate_hz,
                frames_per_packet: 1,
                ..SkpSilkSdkDecControlStruct::default()
            },
            scratch: vec![0_i16; max_frame_samples],
        })
    }

    /// 解码单个 `SILK` 分包（空分包触发丢包 PLC 帧，非空分包展开内嵌多帧）。
    pub(crate) fn decode_packet(
        &mut self,
        payload: &[u8],
        out_pcm: &mut Vec<i16>,
    ) -> Result<(), MediaError> {
        if payload.is_empty() {
            let frames = self.control.frames_per_packet.max(1);
            for _ in 0..frames {
                let mut out_len: c_short = 0;
                // SAFETY: `state` 经 `InitDecoder` 初始化，`control` 有效可变，
                // `lost_flag = 1` 时 `in_data` 与 `n_bytes_in = 0` 不读取输入数据，
                // `scratch` 容量为 `MAX_FRAME_LENGTH_MS * MAX_API_FS_HZ / 1000` 足以容纳单帧。
                let ret = unsafe {
                    SKP_Silk_SDK_Decode(
                        self.state.as_mut_ptr().cast::<c_void>(),
                        &raw mut self.control,
                        1,
                        payload.as_ptr(),
                        0,
                        self.scratch.as_mut_ptr(),
                        &raw mut out_len,
                    )
                };
                if ret != 0 {
                    return Err(MediaError::SilkDecodeFailed { code: ret });
                }
                let decoded_samples = usize::try_from(out_len)
                    .map_err(|_| MediaError::InvalidSilkStream("解码帧采样数为负".to_owned()))?;
                if decoded_samples > self.scratch.len() {
                    return Err(MediaError::InvalidSilkStream(
                        "解码帧采样数超出最大帧缓冲区".to_owned(),
                    ));
                }
                out_pcm.extend_from_slice(&self.scratch[..decoded_samples]);
            }
            return Ok(());
        }

        let payload_len = c_int::try_from(payload.len())
            .map_err(|_| MediaError::InvalidSilkStream("SILK 分包长度溢出 c_int".to_owned()))?;
        let mut frame_count = 0_usize;

        loop {
            let mut out_len: c_short = 0;
            // SAFETY: `state` 已初始化，`control` 有效，`payload` 在 `[0..payload_len]` 范围只读有效，
            // `scratch` 容量大于单帧最大采样数（2880 samples），`out_len` 为有效可写指针。
            let ret = unsafe {
                SKP_Silk_SDK_Decode(
                    self.state.as_mut_ptr().cast::<c_void>(),
                    &raw mut self.control,
                    0,
                    payload.as_ptr(),
                    payload_len,
                    self.scratch.as_mut_ptr(),
                    &raw mut out_len,
                )
            };
            if ret != 0 {
                return Err(MediaError::SilkDecodeFailed { code: ret });
            }
            let decoded_samples = usize::try_from(out_len)
                .map_err(|_| MediaError::InvalidSilkStream("解码帧采样数为负".to_owned()))?;
            if decoded_samples > self.scratch.len() {
                return Err(MediaError::InvalidSilkStream(
                    "解码帧采样数超出最大帧缓冲区".to_owned(),
                ));
            }
            out_pcm.extend_from_slice(&self.scratch[..decoded_samples]);
            frame_count += 1;
            if frame_count > MAX_INPUT_FRAMES {
                return Err(MediaError::InvalidSilkStream(
                    "单分包内嵌帧数超过 SILK 上限 (5)".to_owned(),
                ));
            }
            if self.control.more_internal_decoder_frames == 0 {
                break;
            }
        }

        Ok(())
    }
}

/// 仅用于 `#[cfg(test)]` 合成测试向量的 `SILK v3` 编码器包装。
#[cfg(test)]
pub(crate) fn encode_pcm24k_to_silk_packets(
    samples: &[i16],
    tencent_prefix: bool,
) -> Result<Vec<u8>, MediaError> {
    let mut enc_size_bytes: c_int = 0;
    // SAFETY: `&raw mut enc_size_bytes` 为有效可写 `c_int`。
    let size_ret = unsafe { SKP_Silk_SDK_Get_Encoder_Size(&raw mut enc_size_bytes) };
    if size_ret != 0 || enc_size_bytes <= 0 {
        return Err(MediaError::SilkEncodeFailed { code: size_ret });
    }
    let size_usize = usize::try_from(enc_size_bytes)
        .map_err(|_| MediaError::SilkEncodeFailed { code: size_ret })?;
    let mut state = vec![0_u64; size_usize.div_ceil(size_of::<u64>())];
    let mut enc_status = SkpSilkSdkEncControlStruct::default();

    // SAFETY: `state` 按 C 编码器尺寸向上 8 字节对齐分配，`enc_status` 为有效可变结构体。
    let init_ret = unsafe {
        SKP_Silk_SDK_InitEncoder(state.as_mut_ptr().cast::<c_void>(), &raw mut enc_status)
    };
    if init_ret != 0 {
        return Err(MediaError::SilkEncodeFailed { code: init_ret });
    }

    let sample_rate = 24_000_i32;
    let frame_samples = 480_usize; // 20ms @ 24kHz
    let enc_control = SkpSilkSdkEncControlStruct {
        api_sample_rate: sample_rate,
        max_internal_sample_rate: 24_000,
        packet_size: 480,
        bit_rate: 25_000,
        packet_loss_percentage: 0,
        complexity: 2,
        use_inband_fec: 0,
        use_dtx: 0,
    };

    let mut out = Vec::new();
    if tencent_prefix {
        out.push(0x02_u8);
    }
    out.extend_from_slice(b"#!SILK_V3");

    let mut payload = vec![0_u8; MAX_BYTES_PER_FRAME * MAX_INPUT_FRAMES];
    let mut frame_buf = vec![0_i16; frame_samples];

    for chunk in samples.chunks(frame_samples) {
        frame_buf.fill(0);
        frame_buf[..chunk.len()].copy_from_slice(chunk);
        let mut n_bytes = c_short::try_from(payload.len())
            .map_err(|_| MediaError::SilkEncodeFailed { code: -1 })?;
        let n_samples = c_int::try_from(frame_buf.len())
            .map_err(|_| MediaError::SilkEncodeFailed { code: -1 })?;

        // SAFETY: `state` 已初始化，`enc_control` 有效只读，`frame_buf` 长度为 480，
        // `payload` 容量为 `MAX_BYTES_PER_FRAME * MAX_INPUT_FRAMES`，`n_bytes` 显式传入最大可写长度。
        let ret = unsafe {
            SKP_Silk_SDK_Encode(
                state.as_mut_ptr().cast::<c_void>(),
                &raw const enc_control,
                frame_buf.as_ptr(),
                n_samples,
                payload.as_mut_ptr(),
                &raw mut n_bytes,
            )
        };
        if ret != 0 {
            return Err(MediaError::SilkEncodeFailed { code: ret });
        }
        out.extend_from_slice(&n_bytes.to_le_bytes());
        if n_bytes > 0 {
            let len = usize::try_from(n_bytes)
                .map_err(|_| MediaError::SilkEncodeFailed { code: -1 })?;
            out.extend_from_slice(&payload[..len]);
        }
    }

    if !tencent_prefix {
        out.extend_from_slice(&(-1_i16).to_le_bytes());
    }

    Ok(out)
}
