//! `SILK v3` 语音内存 BLOB 与本地文件双入口转 24kHz/16-bit 单声道 `WAV`。

use std::fs;
use std::path::Path;

use crate::cache::{ensure_output_differs_from_input, write_bytes_atomic};
use crate::error::MediaError;
use crate::silk_ffi::SilkDecoder;
use crate::{DecodeOutcome, MediaKind};

/// 标准 `SILK v3` 头部魔数。
pub const SILK_V3_MAGIC: &[u8; 9] = b"#!SILK_V3";

/// 微信/QQ 语音文件常见的 `0x02` 前导字节。
pub const TENCENT_SILK_V3_PREFIX: u8 = 0x02;

/// 微信语音导出标准采样率（24 kHz）。
pub const SILK_WAV_SAMPLE_RATE: u32 = 24_000;

/// 微信语音导出标准声道数（单声道）。
pub const SILK_WAV_CHANNELS: u16 = 1;

/// 微信语音导出标准采样位深（16-bit signed PCM）。
pub const SILK_WAV_BITS_PER_SAMPLE: u16 = 16;

/// 判断字节切片是否携带微信 `\x02#!SILK_V3` 或标准 `#!SILK_V3` 头。
#[must_use]
pub fn is_silk_v3(data: &[u8]) -> bool {
    strip_silk_header(data).is_some()
}

fn strip_silk_header(data: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = data.strip_prefix(&[TENCENT_SILK_V3_PREFIX]) {
        rest.strip_prefix(SILK_V3_MAGIC.as_slice())
    } else {
        data.strip_prefix(SILK_V3_MAGIC.as_slice())
    }
}

/// 将内存中的 `SILK v3` 字节流直接解码为 24kHz 16-bit 单声道 PCM 采样序列。
pub fn decode_silk_bytes_to_pcm24k(silk: &[u8]) -> Result<Vec<i16>, MediaError> {
    let mut cursor = strip_silk_header(silk).ok_or(MediaError::InvalidSilkHeader)?;
    let rate_i32 = i32::try_from(SILK_WAV_SAMPLE_RATE)
        .map_err(|_| MediaError::OutputTooLarge("采样率超出 i32 范围".to_owned()))?;
    let mut decoder = SilkDecoder::new(rate_i32)?;
    let mut pcm = Vec::new();

    while !cursor.is_empty() {
        if cursor.len() < 2 {
            return Err(MediaError::InvalidSilkStream(
                "分包长度字段截断（不足 2 字节）".to_owned(),
            ));
        }
        let n_bytes = i16::from_le_bytes([cursor[0], cursor[1]]);
        cursor = &cursor[2..];
        if n_bytes < 0 {
            break;
        }
        let payload_len = usize::from(n_bytes.cast_unsigned());
        if cursor.len() < payload_len {
            return Err(MediaError::InvalidSilkStream(format!(
                "分包负载截断：声明 {payload_len} 字节，实际仅剩 {} 字节",
                cursor.len()
            )));
        }
        let (packet, rest) = cursor.split_at(payload_len);
        decoder.decode_packet(packet, &mut pcm)?;
        cursor = rest;
    }

    Ok(pcm)
}

/// 将 16-bit 单声道 PCM 采样序列化为标准 RIFF `WAV` 字节流。
pub fn pcm16_mono_to_wav_bytes(samples: &[i16], sample_rate: u32) -> Result<Vec<u8>, MediaError> {
    let data_bytes = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| MediaError::OutputTooLarge("PCM 字节长度溢出".to_owned()))?;
    let data_u32 = u32::try_from(data_bytes)
        .map_err(|_| MediaError::OutputTooLarge("WAV 数据区超过 4 GiB RIFF 上限".to_owned()))?;
    let riff_size = data_u32
        .checked_add(36)
        .ok_or_else(|| MediaError::OutputTooLarge("WAV RIFF 总长度超过 u32 上限".to_owned()))?;

    let byte_rate = sample_rate
        .checked_mul(u32::from(SILK_WAV_CHANNELS))
        .and_then(|v| v.checked_mul(u32::from(SILK_WAV_BITS_PER_SAMPLE / 8)))
        .ok_or_else(|| MediaError::OutputTooLarge("WAV byte_rate 溢出".to_owned()))?;
    let block_align = SILK_WAV_CHANNELS * (SILK_WAV_BITS_PER_SAMPLE / 8);

    let mut wav = Vec::with_capacity(44 + data_bytes);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&SILK_WAV_CHANNELS.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&SILK_WAV_BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_u32.to_le_bytes());
    for &sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }

    Ok(wav)
}

/// 内存入口：将 `SILK v3` 字节流（如 `media_*.db` 语音 BLOB）直转为标准 24kHz/16-bit 单声道 `WAV`。
pub fn decode_silk_bytes_to_wav_bytes(silk: &[u8]) -> Result<Vec<u8>, MediaError> {
    let pcm = decode_silk_bytes_to_pcm24k(silk)?;
    pcm16_mono_to_wav_bytes(&pcm, SILK_WAV_SAMPLE_RATE)
}

/// 文件入口：只读读取本地 `SILK v3` 文件并原子写入标准 24kHz/16-bit 单声道 `WAV`。
pub fn decode_silk_file_to_wav_file(input: &Path, output: &Path) -> Result<DecodeOutcome, MediaError> {
    ensure_output_differs_from_input(input, output)?;
    let silk_bytes =
        fs::read(input).map_err(|err| MediaError::io(format!("读取 SILK 文件 {}", input.display()), &err))?;
    let wav_bytes = decode_silk_bytes_to_wav_bytes(&silk_bytes)?;
    write_bytes_atomic(output, &wav_bytes)?;
    Ok(DecodeOutcome::Decoded {
        kind: MediaKind::SilkVoice,
        output_path: output.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
pub(crate) fn encode_pcm24k_to_silk_bytes(
    samples: &[i16],
    tencent_prefix: bool,
) -> Result<Vec<u8>, MediaError> {
    crate::silk_ffi::encode_pcm24k_to_silk_packets(samples, tencent_prefix)
}
