//! 纯 Rust `RFC 1321` `MD5` 实现，用于计算微信 `Msg_<md5>` 分表名。

use std::fmt::Write as _;

const SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const K_TABLE: [u32; 64] = [
    0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613,
    0xfd46_9501, 0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193,
    0xa679_438e, 0x49b4_0821, 0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d,
    0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8, 0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed,
    0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a, 0xfffa_3942, 0x8771_f681, 0x6d9d_6122,
    0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70, 0x289b_7ec6, 0xeaa1_27fa,
    0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665, 0xf429_2244,
    0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
    0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb,
    0xeb86_d391,
];

/// 计算输入字节串的小写 32 位十六进制 `MD5` 摘要。
#[must_use]
pub(crate) fn md5_hex(input: &[u8]) -> String {
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = input.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let (chunks, _) = padded.as_chunks::<64>();
    for chunk in chunks {
        let mut words = [0u32; 16];
        let (word_chunks, _) = chunk.as_chunks::<4>();
        for (idx, word_bytes) in word_chunks.iter().enumerate() {
            words[idx] = u32::from_le_bytes(*word_bytes);
        }

        let mut state_a = a0;
        let mut state_b = b0;
        let mut state_c = c0;
        let mut state_d = d0;

        for idx in 0..64 {
            let (round_f, word_idx) = match idx {
                0..=15 => ((state_b & state_c) | ((!state_b) & state_d), idx),
                16..=31 => (
                    (state_d & state_b) | ((!state_d) & state_c),
                    (5 * idx + 1) % 16,
                ),
                32..=47 => (state_b ^ state_c ^ state_d, (3 * idx + 5) % 16),
                _ => (state_c ^ (state_b | (!state_d)), (7 * idx) % 16),
            };
            let temp = state_d;
            state_d = state_c;
            state_c = state_b;
            let sum = state_a
                .wrapping_add(round_f)
                .wrapping_add(K_TABLE[idx])
                .wrapping_add(words[word_idx]);
            state_b = state_b.wrapping_add(sum.rotate_left(SHIFTS[idx]));
            state_a = temp;
        }

        a0 = a0.wrapping_add(state_a);
        b0 = b0.wrapping_add(state_b);
        c0 = c0.wrapping_add(state_c);
        d0 = d0.wrapping_add(state_d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

/// 根据会话 `username` 计算微信 4.x `Msg_<md5>` 表名。
#[must_use]
pub(crate) fn msg_table_name_for_session(session_id: &str) -> String {
    format!("Msg_{}", md5_hex(session_id.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            msg_table_name_for_session("wxid_synthetic_alice"),
            format!("Msg_{}", md5_hex(b"wxid_synthetic_alice"))
        );
    }
}
