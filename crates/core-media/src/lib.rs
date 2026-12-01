//! 微信 4.x 离线媒体容器识别、`V1`/`V2` 解密、`WxAM` 拆包、`SILK v3` 转 `WAV` 与账号缓存隔离。

mod cache;
mod emoji;
mod error;
mod image;
mod silk;
mod silk_ffi;
mod wxam;

pub use cache::{
    AccountMediaCache, MediaCacheCleanOptions, MediaCacheCleanReport, MediaCacheCleanScope,
    MediaCacheStats,
};
pub use emoji::{
    EmoticonKeySource, EmoticonKeySpec, decrypt_emoticon_bytes,
    derive_and_verify_emoticon_key_from_kvcomm, resolve_and_verify_emoticon_key,
    resolve_and_verify_emoticon_key_with_fallback, verify_emoticon_key_with_sample,
};
pub use error::MediaError;
pub use image::{
    DetectedImageFormat, V1XorProbe, V2ContainerHeader, V2ImageKeySpec, batch_decrypt_v2_files,
    decrypt_dat_file, decrypt_v1_xor_bytes, decrypt_v1_xor_file, decrypt_v1_xor_stream,
    decrypt_v2_bytes, decrypt_v2_file, derive_and_verify_v2_key_from_kvcomm, detect_dat_kind,
    detect_plaintext_image_format, detect_v2_sample_format, extract_code_from_kvcomm_filename,
    extract_kvcomm_codes, find_kvcomm_statistic_files, parse_v2_header, probe_v1_xor_header,
    resolve_and_verify_v2_key, verify_v2_key_with_sample,
};
pub use silk::{
    SILK_V3_MAGIC, SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE,
    TENCENT_SILK_V3_PREFIX, decode_silk_bytes_to_pcm24k, decode_silk_bytes_to_wav_bytes,
    decode_silk_file_to_wav_file, is_silk_v3, pcm16_mono_to_wav_bytes,
};
pub use wxam::{
    WxamDecodeOptions, WxamOutputFormat, count_hevc_annex_b_frames, decode_wxam_bytes_to_file,
    decode_wxam_file, effective_wxam_output_format, extract_wxam_hevc_annex_b, is_wxam_animated,
};

/// 微信本地媒体类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    LegacyXorImage,
    V2AesImage,
    WxamHevcImage,
    SilkVoice,
    Mp4Video,
}

/// `V2` 图片容器魔数头前缀。
pub const V2_HEADER_PREFIX: &[u8; 6] = b"\x07\x08V2\x08\x07";

/// `WxAM` 原图容器魔数前缀。
pub const WXAM_HEADER_PREFIX: &[u8; 4] = b"wxgf";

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
    use std::f64::consts::PI;
    use std::fs;
    use std::path::Path;

    use aes::Aes128;
    use aes::cipher::block_padding::Pkcs7;
    use aes::cipher::{BlockEncryptMut as _, KeyInit};
    use ecb::Encryptor;
    use md5::{Digest as _, Md5};
    use chatfolio_core_crypto::{KeySet, OfflineV2MediaKey};
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn build_synthetic_v2_container(
        plaintext: &[u8],
        aes_plain_len: usize,
        xor_len: usize,
        aes_key: &[u8; 16],
        xor_key: u8,
    ) -> Vec<u8> {
        let aes_end = aes_plain_len.min(plaintext.len());
        let xor_start = plaintext.len().saturating_sub(xor_len).max(aes_end);
        let aes_part = &plaintext[..aes_end];
        let mid_part = &plaintext[aes_end..xor_start];
        let xor_part = &plaintext[xor_start..];

        let encryptor = must_ok(
            Encryptor::<Aes128>::new_from_slice(aes_key),
            "构造测试用 AES-128-ECB 加密器",
        );
        let mut aes_buf = vec![0_u8; aes_part.len() + 16];
        aes_buf[..aes_part.len()].copy_from_slice(aes_part);
        let aes_cipher_len = must_ok(
            encryptor.encrypt_padded_mut::<Pkcs7>(&mut aes_buf, aes_part.len()),
            "PKCS7 填充加密 V2 头",
        )
        .len();
        let aes_cipher = &aes_buf[..aes_cipher_len];
        let aes_size = u32::try_from(aes_cipher.len()).unwrap_or(u32::MAX);
        let xor_size = u32::try_from(xor_part.len()).unwrap_or(u32::MAX);

        let mut out = Vec::with_capacity(15 + aes_cipher.len() + mid_part.len() + xor_part.len());
        out.extend_from_slice(V2_HEADER_PREFIX);
        out.extend_from_slice(&aes_size.to_le_bytes());
        out.extend_from_slice(&xor_size.to_le_bytes());
        out.push(0x01);
        out.extend_from_slice(aes_cipher);
        out.extend_from_slice(mid_part);
        out.extend(xor_part.iter().map(|&b| b ^ xor_key));
        out
    }

    fn synthetic_jpeg_bytes(payload_len: usize) -> Vec<u8> {
        let mut img = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00];
        for idx in img.len()..payload_len {
            let b = u8::try_from((idx * 37 + 13) % 251).unwrap_or(0);
            img.push(b);
        }
        img.extend_from_slice(&[0xFF, 0xD9]);
        img
    }

    fn synthetic_png_bytes() -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ]
    }

    fn synthetic_webp_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&20_u32.to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(b"VP8 ");
        out.extend_from_slice(&8_u32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        out
    }

    fn synthetic_wxam_bytes() -> Vec<u8> {
        let hevc = [
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60, // VPS
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, // SPS
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC1, 0x73, 0xD1, 0x89, // PPS
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAF, 0x12, 0x34, 0x56, 0x78, // IDR
        ];
        let offset = 16_u32;
        let len = u32::try_from(hevc.len()).unwrap_or(0);
        let mut wxgf = Vec::with_capacity(16 + hevc.len());
        wxgf.extend_from_slice(WXAM_HEADER_PREFIX);
        wxgf.extend_from_slice(&1_u32.to_le_bytes());
        wxgf.extend_from_slice(&offset.to_le_bytes());
        wxgf.extend_from_slice(&len.to_le_bytes());
        wxgf.extend_from_slice(&hevc);
        wxgf
    }

    fn synthesize_sine_pcm_24k(freq_hz: f64, duration_ms: usize) -> Vec<i16> {
        let sample_count = (24_000 * duration_ms) / 1000;
        let mut pcm = Vec::with_capacity(sample_count);
        for n in 0..sample_count {
            let t = f64::from(u32::try_from(n).unwrap_or(0)) / 24_000.0;
            let amp = (2.0 * PI * freq_hz * t).sin() * 12_000.0;
            let clamped = amp.round().clamp(-32_767.0, 32_767.0);
            #[allow(clippy::cast_possible_truncation)]
            pcm.push(clamped as i16);
        }
        pcm
    }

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

    #[test]
    fn v1_xor_probes_all_formats_and_streams_roundtrip() {
        let jpeg = synthetic_jpeg_bytes(4096);
        let png = synthetic_png_bytes();
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
        let bmp = b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00".to_vec();
        let webp = synthetic_webp_bytes();
        let wxam = synthetic_wxam_bytes();

        let vectors: [(&[u8], u8, DetectedImageFormat); 6] = [
            (&jpeg, 0x5A, DetectedImageFormat::Jpeg),
            (&png, 0xA3, DetectedImageFormat::Png),
            (&gif, 0x3C, DetectedImageFormat::Gif),
            (&bmp, 0x7E, DetectedImageFormat::Bmp),
            (&webp, 0x19, DetectedImageFormat::Webp),
            (&wxam, 0xCC, DetectedImageFormat::Wxam),
        ];

        for (plain, key, expected_fmt) in vectors {
            let encrypted: Vec<u8> = plain.iter().map(|&b| b ^ key).collect();
            let (decoded, probe) = must_ok(decrypt_v1_xor_bytes(&encrypted), "V1 XOR 字节解密");
            assert_eq!(probe.xor_key, key);
            assert_eq!(probe.format, expected_fmt);
            assert_eq!(decoded, plain);

            let mut streamed = Vec::new();
            let stream_probe = must_ok(
                decrypt_v1_xor_stream(encrypted.as_slice(), &mut streamed),
                "V1 XOR 流式解密",
            );
            assert_eq!(stream_probe, probe);
            assert_eq!(streamed, plain);
        }
    }

    #[test]
    fn v2_kvcomm_derivation_supports_hex_and_raw_md5_and_verifies_sample() {
        let dir = must_ok(TempDir::new(), "创建临时 kvcomm 目录");
        let kv_dir = dir.path().join("kvcomm");
        must_ok(fs::create_dir_all(&kv_dir), "创建 kvcomm 子目录");

        let code = 987_654_321_u64;
        let wxid = "wxid_synthetic_demo_001";
        must_ok(
            fs::write(kv_dir.join("key_1001.statistic"), format!("code={code}\n")),
            "写入合成 kvcomm statistic",
        );

        let xor_key = (code & 0xFF) as u8;
        let md5_input = format!("{code}{wxid}");
        let raw_md5 = Md5::digest(md5_input.as_bytes());
        let hex_md5 = format!("{raw_md5:x}");
        let mut hex_key = [0_u8; 16];
        hex_key.copy_from_slice(&hex_md5.as_bytes()[..16]);

        let mut raw_key = [0_u8; 16];
        raw_key.copy_from_slice(&raw_md5);

        let jpeg = synthetic_jpeg_bytes(2048);
        let sample_hex = build_synthetic_v2_container(&jpeg, 1024, 256, &hex_key, xor_key);
        let verified_hex = must_ok(
            resolve_and_verify_v2_key(Some(&kv_dir), Some(wxid), None, &sample_hex),
            "kvcomm hex-prefix 密钥校验",
        );
        assert!(verified_hex.is_sample_verified());
        let decoded_hex = must_ok(decrypt_v2_bytes(&sample_hex, &verified_hex), "解密 hex V2");
        assert_eq!(decoded_hex, jpeg);

        let png = synthetic_png_bytes();
        let sample_raw = build_synthetic_v2_container(&png, 16, 4, &raw_key, xor_key);
        let verified_raw = must_ok(
            resolve_and_verify_v2_key(Some(&kv_dir), Some(wxid), None, &sample_raw),
            "kvcomm raw-md5 密钥校验",
        );
        assert!(verified_raw.is_sample_verified());
        let decoded_raw = must_ok(decrypt_v2_bytes(&sample_raw, &verified_raw), "解密 raw V2");
        assert_eq!(decoded_raw, png);

        let debug_str = format!("{verified_hex:?}");
        assert!(debug_str.contains("REDACTED"));
        assert!(!debug_str.contains(&hex_md5[..16]));
        assert!(!debug_str.contains(&format!("0x{xor_key:02x}")));
        assert!(debug_str.contains(&verified_hex.redacted_tag()));
    }

    #[test]
    fn v2_real_wechat4_plain_aes_size_and_kvcomm_filename_code() {
        let dir = must_ok(TempDir::new(), "创建真实格式 kvcomm 测试目录");
        let kv_dir = dir.path().join("net_1").join("kvcomm");
        must_ok(fs::create_dir_all(&kv_dir), "创建 net_1/kvcomm 子目录");

        let code = 1_357_924_680_u64;
        let bare_wxid = "wxid_synthetic_real42";
        let acct_wxid = "wxid_synthetic_real42_a1b2";
        // 文件体为纯不可解析噪声，验证仅靠文件名 key_<code>_*.statistic 即可派生
        must_ok(
            fs::write(kv_dir.join(format!("key_{code}_report.statistic")), [0xFF, 0x00, 0xAB, 0xCD]),
            "写入二进制 statistic 文件",
        );

        let xor_key = (code & 0xFF) as u8;
        let md5_hex = format!("{:x}", Md5::digest(format!("{code}{bare_wxid}").as_bytes()));
        let mut aes_key = [0_u8; 16];
        aes_key.copy_from_slice(&md5_hex.as_bytes()[..16]);

        // 构造真实微信 4.2 V2 头：header 中记录明文长度 aes_plain=1024，而密文实际为 PKCS7 填充后 1040B
        let jpeg = synthetic_jpeg_bytes(2400);
        let aes_part = &jpeg[..1024];
        let xor_part = &jpeg[1024..];
        let encryptor = must_ok(Encryptor::<Aes128>::new_from_slice(&aes_key), "AES128");
        let mut aes_buf = vec![0_u8; 1024 + 16];
        aes_buf[..1024].copy_from_slice(aes_part);
        let cipher_len = must_ok(
            encryptor.encrypt_padded_mut::<Pkcs7>(&mut aes_buf, 1024),
            "PKCS7 填充",
        )
        .len();
        assert_eq!(cipher_len, 1040);

        let mut real_v2 = Vec::with_capacity(15 + 1040 + xor_part.len());
        real_v2.extend_from_slice(V2_HEADER_PREFIX);
        real_v2.extend_from_slice(&1024_u32.to_le_bytes());
        real_v2.extend_from_slice(&u32::try_from(xor_part.len()).unwrap_or(0).to_le_bytes());
        real_v2.push(0x01);
        real_v2.extend_from_slice(&aes_buf[..cipher_len]);
        real_v2.extend(xor_part.iter().map(|&b| b ^ xor_key));

        // 传入顶层目录 + 带 _4hex 后缀的账号名，均应自动命中并解密还原
        let spec = must_ok(
            resolve_and_verify_v2_key(Some(dir.path()), Some(acct_wxid), None, &real_v2),
            "按真实微信 4.2 布局派生并验证 V2 密钥",
        );
        assert!(spec.is_sample_verified());
        let decoded = must_ok(decrypt_v2_bytes(&real_v2, &spec), "解密真实布局 V2");
        assert_eq!(decoded, jpeg);

        // 也验证小图非 16 对齐明文长度（aes_plain=500 -> cipher=512）
        let small_jpg = synthetic_jpeg_bytes(700);
        let encryptor_small = must_ok(Encryptor::<Aes128>::new_from_slice(&aes_key), "AES128");
        let mut small_buf = vec![0_u8; 512];
        small_buf[..500].copy_from_slice(&small_jpg[..500]);
        let small_clen = must_ok(
            encryptor_small.encrypt_padded_mut::<Pkcs7>(&mut small_buf, 500),
            "PKCS7 500",
        )
        .len();
        assert_eq!(small_clen, 512);
        let mut small_v2 = Vec::new();
        small_v2.extend_from_slice(V2_HEADER_PREFIX);
        small_v2.extend_from_slice(&500_u32.to_le_bytes());
        small_v2.extend_from_slice(&u32::try_from(small_jpg.len() - 500).unwrap_or(0).to_le_bytes());
        small_v2.push(0x01);
        small_v2.extend_from_slice(&small_buf[..small_clen]);
        small_v2.extend(small_jpg[500..].iter().map(|&b| b ^ xor_key));
        let decoded_small = must_ok(decrypt_v2_bytes(&small_v2, &spec), "解密非16对齐 V2");
        assert_eq!(decoded_small, small_jpg);
    }

    #[test]
    fn v2_offline_keyset_fallback_and_unverified_gate() {
        let aes_key = [
            0x10, 0x22, 0x34, 0x46, 0x58, 0x6A, 0x7C, 0x8E, 0x91, 0xA3, 0xB5, 0xC7, 0xD9, 0xEB,
            0x0D, 0x1F,
        ];
        let xor_key = 0x6D;
        let jpeg = synthetic_jpeg_bytes(1600);
        let sample = build_synthetic_v2_container(&jpeg, 512, 128, &aes_key, xor_key);

        let mut key_set = KeySet::new();
        key_set.v2_media_key = Some(OfflineV2MediaKey::from_raw(aes_key, xor_key));

        // 缺少 kvcomm 时回退到 KeySet.v2_media_key，并通过样本校验。
        let missing_kv = Path::new("non_existent_kvcomm_dir");
        let verified = must_ok(
            resolve_and_verify_v2_key(Some(missing_kv), Some("wxid_offline"), Some(&key_set), &sample),
            "KeySet 离线 V2 密钥兜底",
        );
        assert!(verified.is_sample_verified());
        let plain = must_ok(decrypt_v2_bytes(&sample, &verified), "离线 KeySet 解密 V2");
        assert_eq!(plain, jpeg);

        // 未经过 verify_v2_key_with_sample 校验的密钥必须被拒绝。
        let unverified = V2ImageKeySpec::from_raw(aes_key, xor_key);
        let err = decrypt_v2_bytes(&sample, &unverified);
        assert_eq!(err, Err(MediaError::UnverifiedV2Key));

        // 错误密钥样本校验失败且 is_sample_verified 保持 false。
        let mut wrong = V2ImageKeySpec::from_raw([0xAA; 16], 0x11);
        let verify_err = verify_v2_key_with_sample(&mut wrong, &sample);
        assert!(matches!(
            verify_err,
            Err(MediaError::SampleVerificationFailed(_))
        ));
        assert!(!wrong.is_sample_verified());

        // 批量解密同样拒绝未校验密钥。
        let tmp = must_ok(TempDir::new(), "临时目录");
        let batch_err = batch_decrypt_v2_files(&[], tmp.path(), &wrong);
        assert_eq!(batch_err, Err(MediaError::UnverifiedV2Key));
    }

    #[test]
    fn wxam_extracts_hevc_and_falls_back_honestly() {
        let wxam = synthetic_wxam_bytes();
        let hevc = must_ok(extract_wxam_hevc_annex_b(&wxam), "提取 WxAM HEVC");
        assert!(hevc.starts_with(&[0x00, 0x00, 0x00, 0x01, 0x40]));

        let tmp = must_ok(TempDir::new(), "创建 WxAM 测试目录");
        let wxam_path = tmp.path().join("sample.wxam");
        let thumb_path = tmp.path().join("thumb.jpg");
        let out_path = tmp.path().join("out.jpg");
        must_ok(fs::write(&wxam_path, &wxam), "写入测试 wxam");

        // 未配置 ffmpeg -> FallbackThumbnail
        let no_ffmpeg = WxamDecodeOptions::fallback_only(Some(thumb_path.clone()));
        let outcome = must_ok(
            decode_wxam_file(&wxam_path, &out_path, &no_ffmpeg),
            "无 ffmpeg 降级",
        );
        assert!(matches!(
            outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(_),
                ..
            }
        ));
        assert!(!out_path.exists());

        // 配置不存在的 ffmpeg -> FallbackThumbnail
        let missing_ffmpeg = WxamDecodeOptions {
            ffmpeg_path: Some(tmp.path().join("missing_ffmpeg.exe")),
            thumbnail_path: Some(thumb_path.clone()),
            output_format: WxamOutputFormat::Jpeg,
            animated_output_format: None,
            max_frames: None,
        };
        let outcome_missing = must_ok(
            decode_wxam_file(&wxam_path, &out_path, &missing_ffmpeg),
            "缺失 ffmpeg 降级",
        );
        assert!(matches!(
            outcome_missing,
            DecodeOutcome::FallbackThumbnail { .. }
        ));

        // 畸形 wxgf 头 -> FallbackThumbnail
        let bad_wxam_path = tmp.path().join("corrupt.wxam");
        must_ok(fs::write(&bad_wxam_path, b"wxgf\x01\x00\x00\x00badheaderdata"), "写入损坏 wxam");
        let outcome_bad = must_ok(
            decode_wxam_file(&bad_wxam_path, &out_path, &missing_ffmpeg),
            "损坏 WxAM 头降级",
        );
        assert!(matches!(
            outcome_bad,
            DecodeOutcome::FallbackThumbnail { .. }
        ));

        // 原图已被清理 -> FallbackThumbnail
        let cleaned_path = tmp.path().join("cleaned_by_wechat.wxam");
        let outcome_cleaned = must_ok(
            decode_wxam_file(&cleaned_path, &out_path, &no_ffmpeg),
            "缺失原图降级",
        );
        assert!(matches!(
            outcome_cleaned,
            DecodeOutcome::FallbackThumbnail { .. }
        ));
    }

    #[test]
    fn silk_bytes_and_file_roundtrip_to_24k_mono_wav() {
        let pcm = synthesize_sine_pcm_24k(440.0, 240);
        let tencent_silk = must_ok(
            silk::encode_pcm24k_to_silk_bytes(&pcm, true),
            "合成 Tencent SILK v3",
        );
        assert!(is_silk_v3(&tencent_silk));
        assert_eq!(tencent_silk[0], TENCENT_SILK_V3_PREFIX);

        let wav = must_ok(
            decode_silk_bytes_to_wav_bytes(&tencent_silk),
            "内存 SILK BLOB 转 WAV",
        );
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1);
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
        assert_eq!(u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]), 24_000);
        assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16);
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert!(data_len > 0);

        // 验证无 0x02 前导字节的标准 #!SILK_V3 文件入口。
        let std_silk = must_ok(
            silk::encode_pcm24k_to_silk_bytes(&pcm, false),
            "合成标准 SILK v3",
        );
        assert!(is_silk_v3(&std_silk));
        assert!(std_silk.starts_with(SILK_V3_MAGIC));

        let tmp = must_ok(TempDir::new(), "创建 SILK 测试目录");
        let in_path = tmp.path().join("voice.silk");
        let out_path = tmp.path().join("voice.wav");
        must_ok(fs::write(&in_path, &std_silk), "写入测试 SILK 文件");
        let outcome = must_ok(
            decode_silk_file_to_wav_file(&in_path, &out_path),
            "文件入口转 WAV",
        );
        assert_eq!(
            outcome,
            DecodeOutcome::Decoded {
                kind: MediaKind::SilkVoice,
                output_path: out_path.to_string_lossy().into_owned(),
            }
        );
        let file_wav = must_ok(fs::read(&out_path), "读取输出 WAV");
        assert_eq!(&file_wav[0..4], b"RIFF");
        assert!(file_wav.len() > 44);
    }

    #[test]
    fn account_media_cache_isolates_and_deduplicates_by_sha256() {
        let ws = must_ok(TempDir::new(), "创建缓存工作区");
        let cache_a = must_ok(
            AccountMediaCache::open(ws.path(), "wxid_acct_a"),
            "打开账号 A 缓存",
        );
        let cache_b = must_ok(
            AccountMediaCache::open(ws.path(), "wxid_acct_b"),
            "打开账号 B 缓存",
        );

        assert!(
            cache_a
                .cache_dir()
                .ends_with(Path::new("accounts").join("wxid_acct_a").join("media-cache"))
        );
        assert_ne!(cache_a.cache_dir(), cache_b.cache_dir());

        // 拒绝路径穿越账号名。
        assert!(matches!(
            AccountMediaCache::open(ws.path(), "../escape"),
            Err(MediaError::InvalidCacheAccountId(_))
        ));

        // 语音 BLOB 内容哈希去重。
        let pcm = synthesize_sine_pcm_24k(523.25, 160);
        let silk = must_ok(silk::encode_pcm24k_to_silk_bytes(&pcm, true), "合成 SILK");
        let first_voice = must_ok(cache_a.decode_silk_bytes_cached(&silk), "首次解码语音缓存");
        let second_voice = must_ok(cache_a.decode_silk_bytes_cached(&silk), "命中语音缓存");
        assert_eq!(first_voice, second_voice);

        let DecodeOutcome::Decoded { output_path, .. } = first_voice else {
            panic!("语音缓存应返回 Decoded");
        };
        assert!(Path::new(&output_path).starts_with(cache_a.cache_dir()));

        // V1 图片内容哈希去重，只读源文件不被修改。
        let src_dir = ws.path().join("readonly_xwechat");
        must_ok(fs::create_dir_all(&src_dir), "创建只读源目录");
        let jpeg = synthetic_jpeg_bytes(600);
        let v1_dat: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x42).collect();
        let img1 = src_dir.join("msg_1.dat");
        let img2 = src_dir.join("msg_2.dat");
        must_ok(fs::write(&img1, &v1_dat), "写入源图 1");
        must_ok(fs::write(&img2, &v1_dat), "写入源图 2");

        let opts = WxamDecodeOptions::default();
        let d1 = must_ok(
            cache_a.decode_image_file_cached(&img1, None, &opts),
            "解码源图 1",
        );
        let d2 = must_ok(
            cache_a.decode_image_file_cached(&img2, None, &opts),
            "解码源图 2 应命中去重缓存",
        );
        assert_eq!(d1, d2);
        assert_eq!(must_ok(fs::read(&img1), "重读源图 1"), v1_dat);

        let count_jpg = must_ok(fs::read_dir(cache_a.cache_dir()), "列举缓存目录")
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jpg"))
            .count();
        assert_eq!(count_jpg, 1);

        // V2 图片缓存在无缩略图时也能去重且不影响只读源。
        let aes_key = [0x33_u8; 16];
        let v2_dat = build_synthetic_v2_container(&jpeg, 256, 64, &aes_key, 0x77);
        let mut v2_spec = V2ImageKeySpec::from_raw(aes_key, 0x77);
        must_ok(verify_v2_key_with_sample(&mut v2_spec, &v2_dat), "校验 V2 样本");
        let v2_path = src_dir.join("msg_v2.dat");
        must_ok(fs::write(&v2_path, &v2_dat), "写入 V2 源图");
        let v2_d1 = must_ok(
            cache_b.decode_image_file_cached(&v2_path, Some(&v2_spec), &opts),
            "V2 缓存解码 1",
        );
        let v2_d2 = must_ok(
            cache_b.decode_image_bytes_cached(&v2_dat, Some(&v2_spec), &opts),
            "V2 缓存命中 2",
        );
        assert_eq!(v2_d1, v2_d2);
    }

    #[test]
    fn mixed_dat_v2_bounds_wxam_3byte_and_silk_errors() {
        let tmp = must_ok(TempDir::new(), "创建边界测试目录");

        // 1. 混合 V1 / V2 自动分派 decrypt_dat_file
        let jpeg = synthetic_jpeg_bytes(512);
        let v1_path = tmp.path().join("v1.dat");
        let v1_out = tmp.path().join("v1.jpg");
        let v1_bytes: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x2B).collect();
        must_ok(fs::write(&v1_path, &v1_bytes), "写入 V1");
        let r1 = must_ok(decrypt_dat_file(&v1_path, &v1_out, None), "自动解 V1");
        assert!(matches!(
            r1,
            DecodeOutcome::Decoded {
                kind: MediaKind::LegacyXorImage,
                ..
            }
        ));
        assert_eq!(must_ok(fs::read(&v1_out), "读取 V1 明文"), jpeg);

        let aes_key = [0x44_u8; 16];
        let v2_bytes = build_synthetic_v2_container(&jpeg, 128, 32, &aes_key, 0x55);
        let v2_path = tmp.path().join("v2.dat");
        let v2_out = tmp.path().join("v2.jpg");
        must_ok(fs::write(&v2_path, &v2_bytes), "写入 V2");
        let mut spec = V2ImageKeySpec::from_raw(aes_key, 0x55);
        must_ok(verify_v2_key_with_sample(&mut spec, &v2_bytes), "校验 V2");
        let r2 = must_ok(
            decrypt_dat_file(&v2_path, &v2_out, Some(&spec)),
            "自动解 V2",
        );
        assert!(matches!(
            r2,
            DecodeOutcome::Decoded {
                kind: MediaKind::V2AesImage,
                ..
            }
        ));
        assert_eq!(must_ok(fs::read(&v2_out), "读取 V2 明文"), jpeg);

        // 2. 非法 V2 容器长度/对齐校验
        assert!(matches!(
            parse_v2_header(b"\x07\x08V2\x08\x07\x05\x00\x00\x00\x00\x00\x00\x00\x00"),
            Err(MediaError::InvalidV2Container(_))
        ));

        // 3. 扫描 3-byte Annex-B 起始码（无显式偏移表，前导字节非零）
        let mut scan_wxam = Vec::new();
        scan_wxam.extend_from_slice(WXAM_HEADER_PREFIX);
        scan_wxam.extend_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x10, 0x04, 0x01, 0x02]);
        scan_wxam.extend_from_slice(&[0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01]);
        let extracted = must_ok(extract_wxam_hevc_annex_b(&scan_wxam), "3B 起始码扫描");
        assert!(extracted.starts_with(&[0x00, 0x00, 0x01, 0x40, 0x01]));

        // 4. SILK 魔数头与截断分包错误
        assert_eq!(
            decode_silk_bytes_to_wav_bytes(b"NOT_SILK"),
            Err(MediaError::InvalidSilkHeader)
        );
        let mut truncated_silk = b"\x02#!SILK_V3".to_vec();
        truncated_silk.extend_from_slice(&20_i16.to_le_bytes());
        truncated_silk.extend_from_slice(&[1, 2, 3]);
        assert!(matches!(
            decode_silk_bytes_to_wav_bytes(&truncated_silk),
            Err(MediaError::InvalidSilkStream(_))
        ));

        // 5. 文件入口禁止输出覆盖源文件（V1/V2/SILK）
        let v1_same_err = decrypt_v1_xor_file(&v1_path, &v1_path);
        assert!(matches!(
            v1_same_err,
            Err(MediaError::OutputConflictsWithSource { .. })
        ));
        assert_eq!(must_ok(fs::read(&v1_path), "V1 原件未损坏"), v1_bytes);

        let v2_same_err = decrypt_v2_file(&v2_path, &v2_path, &spec);
        assert!(matches!(
            v2_same_err,
            Err(MediaError::OutputConflictsWithSource { .. })
        ));
        assert_eq!(must_ok(fs::read(&v2_path), "V2 原件未损坏"), v2_bytes);

        let silk_sample = must_ok(
            silk::encode_pcm24k_to_silk_bytes(&synthesize_sine_pcm_24k(440.0, 100), true),
            "合成 SILK",
        );
        let silk_same_path = tmp.path().join("voice_same.silk");
        must_ok(fs::write(&silk_same_path, &silk_sample), "写入 SILK");
        let silk_same_err = decode_silk_file_to_wav_file(&silk_same_path, &silk_same_path);
        assert!(matches!(
            silk_same_err,
            Err(MediaError::OutputConflictsWithSource { .. })
        ));
        assert_eq!(
            must_ok(fs::read(&silk_same_path), "SILK 原件未损坏"),
            silk_sample
        );
    }

    #[test]
    fn read_cached_bytes_enforces_whitelist_mime_and_traversal_guards() {
        let ws = must_ok(TempDir::new(), "创建媒体缓存测试工作区");
        let cache = must_ok(
            AccountMediaCache::open(ws.path(), "wxid_synthetic_viewer"),
            "打开账号媒体缓存",
        );

        // 1. 全部 6 种白名单后缀读写与 MIME 映射
        let cases: [(&str, &str, &[u8]); 6] = [
            ("jpg", "image/jpeg", b"\xFF\xD8\xFF\xE0jpeg-sample"),
            ("png", "image/png", b"\x89PNG\r\n\x1A\npng-sample"),
            ("gif", "image/gif", b"GIF89a-sample"),
            ("webp", "image/webp", b"RIFF\x10\x00\x00\x00WEBPVP8 "),
            ("bmp", "image/bmp", b"BMbmp-sample"),
            ("wav", "audio/wav", b"RIFF\x24\x00\x00\x00WAVEfmt "),
        ];
        for (ext, expected_mime, payload) in cases {
            let hash = AccountMediaCache::sha256_hex(payload);
            let cache_key = format!("{hash}.{ext}");
            must_ok(
                fs::write(cache.cached_path_for_hash(&hash, ext), payload),
                "写入合成缓存样本",
            );
            let (read_bytes, mime) =
                must_ok(cache.read_cached_bytes(&cache_key), "读取合法白名单缓存");
            assert_eq!(mime, expected_mime);
            assert_eq!(read_bytes, payload);
        }

        // 2. 合法格式但文件不存在
        let missing_key = format!("{}.jpg", "0".repeat(64));
        assert!(matches!(
            cache.read_cached_bytes(&missing_key),
            Err(MediaError::CachedMediaNotFound(_))
        ));

        // 3. 拦截各类路径穿越、大小写、长度不符、NUL 及非白名单后缀
        let valid_hash = "a".repeat(64);
        let upper_hash = "A".repeat(64);
        let short_hash = "a".repeat(63);
        let long_hash = "a".repeat(65);
        let invalid_keys = [
            String::new(),
            format!("{valid_hash}.jpeg"),
            format!("{valid_hash}.bin"),
            format!("{valid_hash}.txt"),
            format!("{valid_hash}.JPG"),
            format!("{valid_hash}.jpg.bak"),
            format!("{valid_hash}..jpg"),
            format!("{upper_hash}.jpg"),
            format!("{short_hash}.jpg"),
            format!("{long_hash}.jpg"),
            format!("../{}.jpg", "b".repeat(64)),
            format!("..\\{}.jpg", "b".repeat(64)),
            format!("sub/{valid_hash}.png"),
            format!("sub\\{valid_hash}.png"),
            format!("{valid_hash}.jpg\0"),
            format!("{}\0{}.jpg", "a".repeat(31), "b".repeat(32)),
            format!("{}g.jpg", "a".repeat(63)),
        ];
        for bad_key in &invalid_keys {
            assert!(
                matches!(
                    cache.read_cached_bytes(bad_key),
                    Err(MediaError::InvalidCacheKey(_))
                ),
                "非法缓存键 `{bad_key}` 必须被拦截"
            );
        }
    }

    #[test]
    fn media_cache_missing_dir_returns_zero_without_creating_dirs() {
        let ws = must_ok(TempDir::new(), "创建空工作区");
        let account_id = "wxid_synthetic_missing_cache";

        let stats = must_ok(
            AccountMediaCache::inspect_stats_in_workspace(ws.path(), account_id),
            "空账号统计",
        );
        assert_eq!(stats.account_id, account_id);
        assert_eq!(stats.total_files, 0);
        assert_eq!(stats.total_bytes, 0);
        assert_eq!(stats.oldest_modified_unix, None);
        assert_eq!(stats.newest_modified_unix, None);
        assert!(!ws.path().join("accounts").join(account_id).exists());

        let clean = must_ok(
            AccountMediaCache::clean_cache_in_workspace(
                ws.path(),
                account_id,
                &MediaCacheCleanOptions {
                    scope: MediaCacheCleanScope::All,
                    older_than_days: None,
                    dry_run: false,
                },
            ),
            "空账号清理",
        );
        assert_eq!(clean.deleted_files, 0);
        assert_eq!(clean.freed_bytes, 0);
        assert_eq!(clean.skipped_files, 0);
        assert!(!ws.path().join("accounts").join(account_id).exists());
    }

    fn setup_cache_boundary_fixture(
        ws: &Path,
        account_id: &str,
    ) -> (AccountMediaCache, usize, Vec<std::path::PathBuf>) {
        use std::time::{Duration, SystemTime};

        let acct_dir = ws.join("accounts").join(account_id);
        let db_dir = acct_dir.join("db");
        must_ok(fs::create_dir_all(&db_dir), "创建 db 目录");
        let db_file = db_dir.join("contact.db");
        let vault_file = acct_dir.join("vault.dpapi");
        let fts_file = acct_dir.join("fts.db");
        must_ok(fs::write(&db_file, b"sqlite-keep"), "写入 db 文件");
        must_ok(fs::write(&vault_file, b"vault-keep"), "写入 vault 文件");
        must_ok(fs::write(&fts_file, b"fts-keep"), "写入 fts 文件");

        let external_dir = ws.join("xwechat_files").join("wxid_synthetic_src");
        must_ok(fs::create_dir_all(&external_dir), "创建外部受保护目录");
        let external_file = external_dir.join("external_keep.jpg");
        must_ok(fs::write(&external_file, b"external-keep"), "写入外部文件");

        let cache = must_ok(AccountMediaCache::open(ws, account_id), "初始化媒体缓存目录");
        let cache_dir = cache.cache_dir();

        let jpg_path = cache_dir.join("img1.jpg");
        must_ok(fs::write(&jpg_path, vec![1_u8; 100]), "写入 jpg");
        must_ok(fs::write(cache_dir.join("img2.png"), vec![2_u8; 200]), "写入 png");
        must_ok(fs::write(cache_dir.join("voice1.wav"), vec![3_u8; 300]), "写入 wav");
        must_ok(fs::write(cache_dir.join(".partial.tmp"), vec![4_u8; 50]), "写入 tmp");
        must_ok(fs::write(cache_dir.join("meta.bin"), vec![5_u8; 25]), "写入 bin");

        let old_time = SystemTime::now()
            .checked_sub(Duration::from_secs(10 * 86_400))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let jpg_handle = must_ok(
            fs::OpenOptions::new().write(true).open(&jpg_path),
            "打开 jpg 设置 mtime",
        );
        must_ok(jpg_handle.set_modified(old_time), "设置旧 mtime");

        let nested_dir = cache_dir.join("nested_subdir");
        must_ok(fs::create_dir_all(&nested_dir), "创建子目录");
        let nested_file = nested_dir.join("inside.jpg");
        must_ok(fs::write(&nested_file, b"nested-keep"), "写入子目录文件");

        let mut expected_skipped = 1_usize;
        let link_path = cache_dir.join("escape_link");
        #[cfg(windows)]
        if std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_path.to_string_lossy(),
                &external_dir.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|out| out.status.success())
        {
            expected_skipped += 1;
        }
        #[cfg(unix)]
        if std::os::unix::fs::symlink(&external_file, &link_path).is_ok() {
            expected_skipped += 1;
        }

        let protected = vec![db_file, vault_file, fts_file, external_file, nested_file];
        (cache, expected_skipped, protected)
    }

    #[test]
    fn media_cache_stats_and_clean_respect_scopes_days_and_symlinks() {
        let ws = must_ok(TempDir::new(), "创建媒体缓存清理测试工作区");
        let (cache, expected_skipped, protected) =
            setup_cache_boundary_fixture(ws.path(), "wxid_synthetic_cache_clean");
        let cache_dir = cache.cache_dir();

        let stats = must_ok(cache.inspect_stats(), "统计缓存分类");
        assert_eq!(stats.total_files, 5);
        assert_eq!(stats.total_bytes, 675);
        assert_eq!(stats.image_files, 2);
        assert_eq!(stats.image_bytes, 300);
        assert_eq!(stats.audio_files, 1);
        assert_eq!(stats.audio_bytes, 300);
        assert_eq!(stats.other_files, 2);
        assert_eq!(stats.other_bytes, 75);
        assert!(stats.oldest_modified_unix <= stats.newest_modified_unix);

        let dry_report = must_ok(
            cache.clean_cache(&MediaCacheCleanOptions {
                scope: MediaCacheCleanScope::TempFilesOnly,
                older_than_days: None,
                dry_run: true,
            }),
            "预演清理 tmp",
        );
        assert_eq!(dry_report.deleted_files, 1);
        assert_eq!(dry_report.freed_bytes, 50);
        assert_eq!(dry_report.skipped_files, expected_skipped);
        assert_eq!(dry_report.remaining_files, 4);
        assert!(cache_dir.join(".partial.tmp").exists());

        let tmp_clean = must_ok(
            cache.clean_cache(&MediaCacheCleanOptions {
                scope: MediaCacheCleanScope::TempFilesOnly,
                older_than_days: None,
                dry_run: false,
            }),
            "清理 tmp",
        );
        assert_eq!(tmp_clean.deleted_files, 1);
        assert!(!cache_dir.join(".partial.tmp").exists());

        let old_img_clean = must_ok(
            cache.clean_cache(&MediaCacheCleanOptions {
                scope: MediaCacheCleanScope::ImagesOnly,
                older_than_days: Some(7),
                dry_run: false,
            }),
            "按天数清理旧图片",
        );
        assert_eq!(old_img_clean.deleted_files, 1);
        assert_eq!(old_img_clean.freed_bytes, 100);
        assert!(!cache_dir.join("img1.jpg").exists());
        assert!(cache_dir.join("img2.png").exists());

        let audio_clean = must_ok(
            cache.clean_cache(&MediaCacheCleanOptions {
                scope: MediaCacheCleanScope::AudioOnly,
                older_than_days: None,
                dry_run: false,
            }),
            "清理语音",
        );
        assert_eq!(audio_clean.deleted_files, 1);
        assert!(!cache_dir.join("voice1.wav").exists());

        let all_clean = must_ok(
            cache.clean_cache(&MediaCacheCleanOptions {
                scope: MediaCacheCleanScope::All,
                older_than_days: None,
                dry_run: false,
            }),
            "全量清理剩余缓存",
        );
        assert_eq!(all_clean.deleted_files, 2);
        assert_eq!(all_clean.freed_bytes, 225);
        assert_eq!(all_clean.skipped_files, expected_skipped);
        assert_eq!(all_clean.remaining_files, 0);

        for path in protected {
            assert!(path.exists(), "受保护文件不得被清理: {}", path.display());
        }
    }

    fn encrypt_synthetic_emoticon_cbc(plain: &[u8], aes_key: &[u8; 16]) -> Vec<u8> {
        use cbc::cipher::KeyIvInit as _;

        let encryptor = must_ok(
            cbc::Encryptor::<Aes128>::new_from_slices(aes_key, aes_key),
            "构造测试用 AES-128-CBC 加密器",
        );
        let mut buf = vec![0_u8; plain.len() + 16];
        buf[..plain.len()].copy_from_slice(plain);
        let cipher_len = must_ok(
            encryptor.encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len()),
            "PKCS7 填充加密表情样本",
        )
        .len();
        buf.truncate(cipher_len);
        buf
    }

    #[test]
    fn emoticon_kvcomm_derivation_verifies_raw_and_ascii_hex_keys_and_rejects_unverified_or_wrong() {
        let dir = must_ok(TempDir::new(), "创建表情 kvcomm 测试目录");
        let kv_dir = dir.path().join("kvcomm");
        must_ok(fs::create_dir_all(&kv_dir), "创建 kvcomm 目录");

        let code = 2_468_135_790_u64;
        let bare_wxid = "wxid_synthetic_emoji";
        let acct_wxid = "wxid_synthetic_emoji_a1b2";
        must_ok(
            fs::write(kv_dir.join(format!("key_{code}_emoji.statistic")), [0x01, 0x02]),
            "写入合成 kvcomm 文件",
        );

        // 1. 原始 16 字节 MD5 摘要密钥（bare_wxid）
        let raw_digest = Md5::digest(format!("{code}{bare_wxid}EMOTICON").as_bytes());
        let mut raw_key = [0_u8; 16];
        raw_key.copy_from_slice(&raw_digest);
        let gif_plain = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xFF\xFF\xFF!".to_vec();
        let gif_cipher = encrypt_synthetic_emoticon_cbc(&gif_plain, &raw_key);

        let verified_raw = must_ok(
            derive_and_verify_emoticon_key_from_kvcomm(&kv_dir, acct_wxid, &gif_cipher),
            "kvcomm 原始 16B 摘要表情密钥验真",
        );
        assert!(verified_raw.is_sample_verified());
        assert_eq!(
            must_ok(decrypt_emoticon_bytes(&gif_cipher, &verified_raw), "CBC 解密 GIF"),
            gif_plain
        );

        // 2. 32 位小写 hex 前 16 ASCII 字节密钥（acct_wxid）
        let hex_full = format!(
            "{:x}",
            Md5::digest(format!("{code}{acct_wxid}EMOTICON").as_bytes())
        );
        let mut ascii_hex_key = [0_u8; 16];
        ascii_hex_key.copy_from_slice(&hex_full.as_bytes()[..16]);
        let webp_plain = synthetic_webp_bytes();
        let webp_cipher = encrypt_synthetic_emoticon_cbc(&webp_plain, &ascii_hex_key);

        let verified_hex = must_ok(
            derive_and_verify_emoticon_key_from_kvcomm(&kv_dir, acct_wxid, &webp_cipher),
            "kvcomm 前 16 ASCII hex 表情密钥验真",
        );
        assert!(verified_hex.is_sample_verified());
        assert_eq!(
            must_ok(decrypt_emoticon_bytes(&webp_cipher, &verified_hex), "CBC 解密 WebP"),
            webp_plain
        );

        // 3. Debug 脱敏与 8 位指纹检查
        let debug_str = format!("{verified_hex:?}");
        assert!(debug_str.contains("REDACTED"));
        assert!(debug_str.contains(&verified_hex.redacted_tag()));
        assert!(!debug_str.contains(&hex_full[..16]));

        // 4. 未验真密钥、错误密钥与非图像密文拒绝
        let unverified = EmoticonKeySpec::from_raw(raw_key);
        assert!(matches!(
            decrypt_emoticon_bytes(&gif_cipher, &unverified),
            Err(MediaError::SampleVerificationFailed(_))
        ));

        let mut wrong = EmoticonKeySpec::from_raw([0x5C_u8; 16]);
        assert!(matches!(
            verify_emoticon_key_with_sample(&mut wrong, &gif_cipher),
            Err(MediaError::SampleVerificationFailed(_))
        ));
        assert!(!wrong.is_sample_verified());

        let non_image_cipher = encrypt_synthetic_emoticon_cbc(b"NOT_AN_IMAGE_PAYLOAD_1234", &raw_key);
        assert!(matches!(
            decrypt_emoticon_bytes(&non_image_cipher, &verified_raw),
            Err(MediaError::SampleVerificationFailed(_))
        ));
    }

    #[test]
    fn decode_emoji_bytes_cached_handles_plaintext_wxam_and_v2() {
        let ws = must_ok(TempDir::new(), "创建表情分层缓存测试工作区");
        let cache = must_ok(
            AccountMediaCache::open(ws.path(), "wxid_synthetic_emoji_plain_v2"),
            "打开表情测试缓存",
        );
        let no_ffmpeg = WxamDecodeOptions::default();

        // 1. 明文 GIF / WebP / PNG 直存与 SHA-256 缓存命中
        let gif_plain = b"GIF89a\x01\x00\x01\x00\x80\x00\x00!".to_vec();
        let webp_plain = synthetic_webp_bytes();
        let png_plain = synthetic_png_bytes();
        for (plain, expected_ext) in [
            (gif_plain.as_slice(), "gif"),
            (webp_plain.as_slice(), "webp"),
            (png_plain.as_slice(), "png"),
        ] {
            let first = must_ok(
                cache.decode_emoji_bytes_cached(plain, None, None, &no_ffmpeg),
                "明文表情直存",
            );
            let second = must_ok(
                cache.decode_emoji_bytes_cached(plain, None, None, &no_ffmpeg),
                "明文表情命中缓存",
            );
            assert_eq!(first, second);
            let DecodeOutcome::Decoded { output_path, .. } = first else {
                panic!("明文表情应返回 Decoded");
            };
            assert_eq!(
                Path::new(&output_path).extension().and_then(|e| e.to_str()),
                Some(expected_ext)
            );
            assert_eq!(must_ok(fs::read(&output_path), "读回直存表情"), plain);
        }

        // 2. 裸 WxAM (wxgf) 无 ffmpeg 诚实降级
        let thumb_path = ws.path().join("thumb_fallback.bin");
        let wxam_opts = WxamDecodeOptions::fallback_only(Some(thumb_path));
        let wxam_plain = synthetic_wxam_bytes();
        let wxam_outcome = must_ok(
            cache.decode_emoji_bytes_cached(&wxam_plain, None, None, &wxam_opts),
            "裸 WxAM 表情降级",
        );
        assert!(matches!(
            wxam_outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(_),
                ..
            }
        ));

        // 3. 动态 V2 容器表情（PNG 直存 + 内嵌 wxgf 降级）
        let v2_aes = [0x2A_u8; 16];
        let v2_xor = 0x4E;
        let v2_png = build_synthetic_v2_container(&png_plain, 16, 4, &v2_aes, v2_xor);
        let mut v2_spec = V2ImageKeySpec::from_raw(v2_aes, v2_xor);
        must_ok(verify_v2_key_with_sample(&mut v2_spec, &v2_png), "校验 V2 表情样本");
        let v2_outcome = must_ok(
            cache.decode_emoji_bytes_cached(&v2_png, Some(&v2_spec), None, &no_ffmpeg),
            "V2 表情解码",
        );
        assert!(matches!(
            v2_outcome,
            DecodeOutcome::Decoded {
                kind: MediaKind::V2AesImage,
                ..
            }
        ));

        let v2_wxam = build_synthetic_v2_container(&wxam_plain, 16, 8, &v2_aes, v2_xor);
        let v2_wxam_outcome = must_ok(
            cache.decode_emoji_bytes_cached(&v2_wxam, Some(&v2_spec), None, &wxam_opts),
            "V2 内嵌 wxgf 表情降级",
        );
        assert!(matches!(
            v2_wxam_outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn decode_emoji_bytes_cached_handles_cbc_v1_and_errors() {
        let ws = must_ok(TempDir::new(), "创建 CBC 表情缓存测试工作区");
        let cache = must_ok(
            AccountMediaCache::open(ws.path(), "wxid_synthetic_emoji_cbc_v1"),
            "打开表情测试缓存",
        );
        let no_ffmpeg = WxamDecodeOptions::default();
        let thumb_path = ws.path().join("thumb_cbc_fallback.bin");
        let wxam_opts = WxamDecodeOptions::fallback_only(Some(thumb_path.clone()));

        let gif_plain = b"GIF89a\x01\x00\x01\x00\x80\x00\x00!".to_vec();
        let png_plain = synthetic_png_bytes();
        let wxam_plain = synthetic_wxam_bytes();

        // 4. 微信 4.x AES-128-CBC 表情（GIF 解码去重 + 加密 wxgf 降级缩略图）
        let cbc_key_raw = [0x7B_u8; 16];
        let cbc_gif = encrypt_synthetic_emoticon_cbc(&gif_plain, &cbc_key_raw);
        let mut emoticon_spec = EmoticonKeySpec::from_raw(cbc_key_raw);
        must_ok(
            verify_emoticon_key_with_sample(&mut emoticon_spec, &cbc_gif),
            "验真 CBC 表情样本",
        );

        let cbc_first = must_ok(
            cache.decode_emoji_bytes_cached(&cbc_gif, None, Some(&emoticon_spec), &no_ffmpeg),
            "CBC 表情首次解码",
        );
        let cbc_second = must_ok(
            cache.decode_emoji_bytes_cached(&cbc_gif, None, Some(&emoticon_spec), &no_ffmpeg),
            "CBC 表情命中缓存",
        );
        assert_eq!(cbc_first, cbc_second);
        let DecodeOutcome::Decoded { output_path, .. } = cbc_first else {
            panic!("CBC GIF 表情应返回 Decoded");
        };
        assert_eq!(
            Path::new(&output_path).extension().and_then(|e| e.to_str()),
            Some("gif")
        );
        assert_eq!(must_ok(fs::read(&output_path), "读回 CBC GIF"), gif_plain);

        let cbc_wxgf = encrypt_synthetic_emoticon_cbc(&wxam_plain, &cbc_key_raw);
        let cbc_wxgf_outcome = must_ok(
            cache.decode_emoji_bytes_cached(&cbc_wxgf, None, Some(&emoticon_spec), &wxam_opts),
            "CBC 加密 wxgf 表情降级",
        );
        assert!(matches!(
            cbc_wxgf_outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(ref p),
                ..
            } if p == &thumb_path.to_string_lossy()
        ));

        // 5. V1 XOR 兜底解密（即便同时提供 emoticon_spec 也应回退成功）
        let v1_png: Vec<u8> = png_plain.iter().map(|&b| b ^ 0x55).collect();
        let v1_outcome = must_ok(
            cache.decode_emoji_bytes_cached(&v1_png, None, Some(&emoticon_spec), &no_ffmpeg),
            "V1 XOR 兜底解码表情",
        );
        assert!(matches!(
            v1_outcome,
            DecodeOutcome::Decoded {
                kind: MediaKind::LegacyXorImage,
                ..
            }
        ));

        // 6. 损坏载荷与未验真密钥均返回明确错误，不写出损坏缓存文件
        let before_count = must_ok(fs::read_dir(cache.cache_dir()), "读取缓存目录").count();
        let unverified_spec = EmoticonKeySpec::from_raw(cbc_key_raw);
        let corrupt = [0x11_u8, 0x22, 0x33, 0x44, 0x55];
        assert!(
            cache
                .decode_emoji_bytes_cached(&corrupt, None, Some(&unverified_spec), &no_ffmpeg)
                .is_err()
        );
        let after_count = must_ok(fs::read_dir(cache.cache_dir()), "再次读取缓存目录").count();
        assert_eq!(before_count, after_count);
    }

    #[test]
    fn bmp_magic_rejects_short_or_nonzero_reserved_and_account_id_rejects_whitespace() {
        // 1. 短于 14 字节或保留字段 [6..10] 非零均不得误判为明文 BMP 或 V1 XOR BMP
        let short_bm = b"BM123456789";
        assert_eq!(detect_plaintext_image_format(short_bm), None);
        assert!(probe_v1_xor_header(short_bm).is_err());

        let nonzero_reserved = b"BM\x36\x00\x00\x00\x01\x00\x00\x00\x36\x00\x00\x00";
        assert_eq!(detect_plaintext_image_format(nonzero_reserved), None);
        let xor_nonzero: Vec<u8> = nonzero_reserved.iter().map(|&b| b ^ 0x4A).collect();
        assert!(probe_v1_xor_header(&xor_nonzero).is_err());

        // 2. 合法 14B BMP（保留字段全 0）仍正常通过
        let valid_bmp = b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00";
        assert_eq!(
            detect_plaintext_image_format(valid_bmp),
            Some(DetectedImageFormat::Bmp)
        );

        // 3. 拦截首尾空白或控制字符绕过账号目录隔离
        let ws = must_ok(TempDir::new(), "创建临时工作区");
        assert!(matches!(
            AccountMediaCache::open(ws.path(), ".. "),
            Err(MediaError::InvalidCacheAccountId(_))
        ));
        assert!(matches!(
            AccountMediaCache::open(ws.path(), " acct_ok"),
            Err(MediaError::InvalidCacheAccountId(_))
        ));
        assert!(matches!(
            AccountMediaCache::open(ws.path(), "acct\nctrl"),
            Err(MediaError::InvalidCacheAccountId(_))
        ));
    }

    #[test]
    fn wxam_ffmpeg_timeout_kills_process_cleans_temps_and_falls_back() {
        let tmp = must_ok(TempDir::new(), "创建 WxAM 超时测试目录");
        let wxam_bytes = synthetic_wxam_bytes();
        let thumb_path = tmp.path().join("thumb.jpg");
        must_ok(fs::write(&thumb_path, b"\xFF\xD8\xFF\xE0thumb"), "写入缩略图");
        let out_path = tmp.path().join("decoded.jpg");

        #[cfg(windows)]
        let script_path = {
            let p = tmp.path().join("hang_ffmpeg.cmd");
            must_ok(
                fs::write(&p, "@echo off\r\npowershell -NoProfile -Command \"Start-Sleep -Seconds 5\" >nul 2>&1\r\n"),
                "写入模拟挂起脚本",
            );
            p
        };
        #[cfg(not(windows))]
        let script_path = {
            use std::os::unix::fs::PermissionsExt;
            let p = tmp.path().join("hang_ffmpeg.sh");
            must_ok(fs::write(&p, "#!/bin/sh\nsleep 5\n"), "写入模拟挂起脚本");
            let mut perms = must_ok(fs::metadata(&p), "stat").permissions();
            perms.set_mode(0o755);
            must_ok(fs::set_permissions(&p, perms), "chmod");
            p
        };

        let opts = WxamDecodeOptions {
            ffmpeg_path: Some(script_path),
            thumbnail_path: Some(thumb_path.clone()),
            output_format: WxamOutputFormat::Jpeg,
            animated_output_format: None,
            max_frames: None,
        };
        let outcome = must_ok(
            wxam::decode_wxam_bytes_to_file_with_timeout(
                &wxam_bytes,
                &out_path,
                &opts,
                std::time::Duration::from_millis(120),
            ),
            "超时必须平稳降级",
        );
        assert!(matches!(
            outcome,
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: Some(ref p),
                ref reason,
            } if p == &thumb_path.to_string_lossy() && reason.contains("超时")
        ));
        assert!(!out_path.exists());
        let leftover_wxam_temps: Vec<_> = must_ok(fs::read_dir(tmp.path()), "扫描临时文件")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".wxam_"))
            .collect();
        assert!(leftover_wxam_temps.is_empty(), "临时文件必须清理干净");
    }

    fn synthetic_multi_frame_wxam_bytes() -> Vec<u8> {
        // 含 VPS/SPS/PPS 与两帧 IDR_W_RADL (nal_type=19, first_slice_segment_in_pic_flag=1 -> 0x80)
        let hevc: Vec<u8> = vec![
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60, // VPS
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, // SPS
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC1, 0x73, 0xD1, 0x89, // PPS
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAF, 0x12, 0x34, 0x56, 0x78, // Frame 1 IDR
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0x9E, 0x21, 0x43, 0x65, 0x87, // Frame 2 IDR
        ];
        let offset: u32 = 16;
        let len: u32 = u32::try_from(hevc.len()).unwrap_or(0);
        let mut wxgf = Vec::with_capacity(16 + hevc.len());
        wxgf.extend_from_slice(WXAM_HEADER_PREFIX);
        wxgf.extend_from_slice(&1_u32.to_le_bytes());
        wxgf.extend_from_slice(&offset.to_le_bytes());
        wxgf.extend_from_slice(&len.to_le_bytes());
        wxgf.extend_from_slice(&hevc);
        wxgf
    }

    #[test]
    fn animated_wxam_detection_args_and_webp_to_gif_cache_fallback() {
        let single = synthetic_wxam_bytes();
        let multi = synthetic_multi_frame_wxam_bytes();
        assert!(!is_wxam_animated(&single));
        assert!(is_wxam_animated(&multi));

        let tmp = must_ok(TempDir::new(), "创建动图 mock ffmpeg 目录");
        let args_log = tmp.path().join("ffmpeg_args.log");

        // Mock ffmpeg：记录所有命令行参数，写出带魔数头的内容，且当输出以 .webp 结尾时模拟编码器不支持退出非零
        #[cfg(windows)]
        let mock_ffmpeg = {
            let p = tmp.path().join("mock_ffmpeg.cmd");
            let script = format!(
                "@echo off\r\nset \"last=\"\r\nfor %%a in (%*) do set \"last=%%~a\"\r\necho %* >> \"{}\"\r\nfor %%f in (\"%last%\") do if /I \"%%~xf\"==\".webp\" exit /b 1\r\necho GIF89aMOCK> \"%last%\"\r\nexit /b 0\r\n",
                args_log.display()
            );
            must_ok(fs::write(&p, script), "写入 mock ffmpeg cmd");
            p
        };
        #[cfg(not(windows))]
        let mock_ffmpeg = {
            use std::os::unix::fs::PermissionsExt;
            let p = tmp.path().join("mock_ffmpeg.sh");
            let script = format!(
                "#!/bin/sh\nlast=\"\"\nfor a in \"$@\"; do last=\"$a\"; done\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \"$last\" in\n  *.webp) exit 1 ;;\n  *) printf 'GIF89aMOCK' > \"$last\"; exit 0 ;;\nesac\n",
                args_log.display()
            );
            must_ok(fs::write(&p, script), "写入 mock ffmpeg sh");
            let mut perms = must_ok(fs::metadata(&p), "stat").permissions();
            perms.set_mode(0o755);
            must_ok(fs::set_permissions(&p, perms), "chmod");
            p
        };

        // 1. 单帧 wxgf 即使启用了 animated_output_format 仍应按静态输出并包含 -frames:v 1
        let single_opts = WxamDecodeOptions {
            ffmpeg_path: Some(mock_ffmpeg.clone()),
            thumbnail_path: None,
            output_format: WxamOutputFormat::Png,
            animated_output_format: Some(WxamOutputFormat::Gif),
            max_frames: Some(300),
        };
        assert_eq!(
            effective_wxam_output_format(&single, &single_opts),
            WxamOutputFormat::Png
        );
        let static_out = tmp.path().join("single.png");
        let static_res = must_ok(
            decode_wxam_bytes_to_file(&single, &static_out, &single_opts),
            "单帧 WxAM 解码",
        );
        assert!(matches!(static_res, DecodeOutcome::Decoded { .. }));
        let logged_single = must_ok(fs::read_to_string(&args_log), "读取单帧 ffmpeg 日志");
        assert!(logged_single.contains("-frames:v 1"));

        // 2. 多帧 wxgf 且 animated_output_format = Webp 时应自动回退至 .gif 缓存并去掉 -frames:v 1
        let ws = tmp.path().join("workspace");
        let cache = must_ok(
            AccountMediaCache::open(&ws, "wxid_synthetic_anim"),
            "打开动图缓存",
        );
        let anim_webp_opts = WxamDecodeOptions {
            ffmpeg_path: Some(mock_ffmpeg),
            thumbnail_path: None,
            output_format: WxamOutputFormat::Png,
            animated_output_format: Some(WxamOutputFormat::Webp),
            max_frames: None,
        };
        let cache_res = must_ok(
            cache.decode_emoji_bytes_cached(&multi, None, None, &anim_webp_opts),
            "多帧 WxAM WebP 回退 GIF 缓存",
        );
        let DecodeOutcome::Decoded { output_path, .. } = cache_res else {
            panic!("多帧 WxAM 应成功回退输出 GIF");
        };
        assert!(
            Path::new(&output_path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gif")),
            "WebP 失败后应自动回退并缓存为 .gif，实际: {output_path}"
        );
        let logged_all = must_ok(fs::read_to_string(&args_log), "读取全部 ffmpeg 日志");
        let gif_invocations: Vec<&str> = logged_all
            .lines()
            .filter(|line| line.contains(".gif"))
            .collect();
        assert_ne!(gif_invocations.len(), 0);
        assert!(
            gif_invocations.iter().all(|line| !line.contains("-frames:v 1")),
            "未设 max_frames 的多帧动图绝不能附加 -frames:v 1: {gif_invocations:?}"
        );
    }
}
