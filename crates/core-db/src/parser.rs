//! `Zstd` 消息解压与 `XML` / `Protobuf` 扩展消息结构化解析。

use std::collections::BTreeMap;
use std::io::Read as _;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::error::DbError;
use crate::model::{
    CardCategory, ForwardedItem, InfoCard, MessageKind, ParsedContent,
};

/// `Zstd` 帧魔数 `0x28 0xB5 0x2F 0xFD`。
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// 单条消息 `Zstd` 解压安全上限（16 MiB，防畸形载荷耗尽内存）。
pub const MAX_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// `MergedForward` 最大递归展开深度，防止恶意嵌套触发栈溢出。
pub const MAX_FORWARD_DEPTH: usize = 8;

/// 消息解析产物。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedMessagePayload {
    pub kind: MessageKind,
    pub text: String,
    pub content: ParsedContent,
    pub raw_type: i32,
    pub sub_type: i32,
    pub was_zstd_compressed: bool,
    pub group_sender_prefix: Option<String>,
}

/// 单条语音本地转文字缓存安全上限（16 KiB）。
pub const MAX_VOICE_TRANSCRIPT_BYTES: usize = 16 * 1024;

/// `packed_info_data`（`Protobuf`）中提取的媒体/文件名与语音转文字提示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackedInfoHints {
    pub strings: Vec<String>,
    pub file_name: Option<String>,
    pub md5: Option<String>,
    pub md5_candidates: Vec<String>,
    pub voice_transcript: Option<String>,
}

/// 使用 `Zstd` 无损解压消息体字节流，限制最大输出字节数。
pub fn decompress_zstd(bytes: &[u8]) -> Result<Vec<u8>, DbError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let decoder = zstd::stream::Decoder::new(bytes)
        .map_err(|err| DbError::Zstd(format!("初始化解码器失败: {err}")))?;
    let limit = u64::try_from(MAX_DECOMPRESSED_BYTES)
        .map_err(|_| DbError::Zstd("解压上限转换失败".to_owned()))?
        .saturating_add(1);
    let mut limited = decoder.take(limit);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|err| DbError::Zstd(format!("解压数据流失败: {err}")))?;
    if out.len() > MAX_DECOMPRESSED_BYTES {
        return Err(DbError::Zstd(format!(
            "解压大小超过安全上限 ({MAX_DECOMPRESSED_BYTES} 字节)"
        )));
    }
    Ok(out)
}

/// 检测并按需解压 `Zstd` 载荷；若 `compress_flag != 0` 但非合法 `Zstd` 流且原本已是文本/`XML`，则安全回退。
#[must_use]
pub fn maybe_decompress_payload(raw: &[u8], compress_flag: i32) -> (Vec<u8>, bool, Option<String>) {
    if raw.is_empty() {
        return (Vec::new(), false, None);
    }
    let has_magic = raw.starts_with(&ZSTD_MAGIC);
    let looks_plain_text = raw.starts_with(b"<") || raw.starts_with(b"{");
    if has_magic || (compress_flag != 0 && !looks_plain_text) {
        match decompress_zstd(raw) {
            Ok(decompressed) => return (decompressed, true, None),
            Err(err) => {
                if !has_magic && std::str::from_utf8(raw).is_ok() {
                    return (raw.to_vec(), false, None);
                }
                return (raw.to_vec(), false, Some(err.to_string()));
            }
        }
    }
    (raw.to_vec(), false, None)
}

/// 解析微信 4.x 消息原始载荷（自动处理 `Zstd`、群消息发送者前缀、`XML` 与 `Protobuf`）。
#[must_use]
pub fn parse_message_payload(
    full_local_type: i64,
    raw_payload: &[u8],
    compress_flag: i32,
    packed_info_data: Option<&[u8]>,
    is_group: bool,
) -> DecodedMessagePayload {
    let (raw_type, packed_sub_type) = split_local_type(full_local_type);
    let (payload_bytes, was_zstd_compressed, decompress_err) =
        maybe_decompress_payload(raw_payload, compress_flag);

    if let Some(err_msg) = decompress_err {
        let summary = format!("[未知消息类型: {raw_type}] Zstd 解压失败 ({err_msg})");
        return DecodedMessagePayload {
            kind: MessageKind::Unknown(raw_type),
            text: summary.clone(),
            content: ParsedContent::Unknown { raw_type, summary },
            raw_type,
            sub_type: packed_sub_type,
            was_zstd_compressed: false,
            group_sender_prefix: None,
        };
    }

    let packed_hints = packed_info_data.map(extract_packed_info_hints);

    let trimmed_bytes = strip_trailing_nuls(&payload_bytes);
    let has_binary_ctrl = trimmed_bytes
        .iter()
        .any(|&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t'));

    let text_owned = if !has_binary_ctrl
        && let Ok(s) = std::str::from_utf8(trimmed_bytes)
    {
        s.to_owned()
    } else {
        if let Some(proto) = try_decode_protobuf_payload(
            raw_type,
            packed_sub_type,
            &payload_bytes,
            packed_hints.as_ref(),
            was_zstd_compressed,
        ) {
            return proto;
        }
        if let Ok(s) = std::str::from_utf8(trimmed_bytes) {
            s.to_owned()
        } else {
            let summary = format!(
                "[未知消息类型: {raw_type}] 二进制载荷 ({} 字节)",
                payload_bytes.len()
            );
            return DecodedMessagePayload {
                kind: MessageKind::Unknown(raw_type),
                text: summary.clone(),
                content: ParsedContent::Unknown { raw_type, summary },
                raw_type,
                sub_type: packed_sub_type,
                was_zstd_compressed,
                group_sender_prefix: None,
            };
        }
    };

    let (group_sender_prefix, body) = if is_group {
        split_group_sender_prefix(&text_owned)
    } else {
        (None, text_owned.as_str())
    };

    decode_text_or_xml(
        raw_type,
        packed_sub_type,
        body,
        packed_hints.as_ref(),
        was_zstd_compressed,
        group_sender_prefix,
    )
}

fn strip_trailing_nuls(mut bytes: &[u8]) -> &[u8] {
    while let Some((&0, rest)) = bytes.split_last() {
        bytes = rest;
    }
    bytes
}

#[must_use]
fn split_local_type(full: i64) -> (i32, i32) {
    let unsigned = u64::from_ne_bytes(full.to_ne_bytes());
    let low = i32::try_from(unsigned & 0x7FFF_FFFF).unwrap_or(0);
    let high = i32::try_from((unsigned >> 32) & 0x7FFF_FFFF).unwrap_or(0);
    (low, high)
}

fn split_group_sender_prefix(text: &str) -> (Option<String>, &str) {
    let Some((first_line, rest)) = text.split_once(":\n") else {
        return (None, text);
    };
    let candidate = first_line.trim();
    if !candidate.is_empty()
        && candidate.len() <= 64
        && !candidate.contains('<')
        && !candidate.contains(' ')
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'@')
    {
        return (Some(candidate.to_owned()), rest);
    }
    (None, text)
}

fn decode_text_or_xml(
    raw_type: i32,
    packed_sub_type: i32,
    body: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let trimmed = body.trim();
    match raw_type {
        1 => {
            let text = body.to_owned();
            DecodedMessagePayload {
                kind: MessageKind::Text,
                text: text.clone(),
                content: ParsedContent::Text { text },
                raw_type,
                sub_type: packed_sub_type,
                was_zstd_compressed,
                group_sender_prefix,
            }
        }
        10000 | 10002 => {
            let text = if trimmed.starts_with('<') {
                extract_xml_plain_text(trimmed)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| trimmed.to_owned())
            } else {
                trimmed.to_owned()
            };
            DecodedMessagePayload {
                kind: MessageKind::System,
                text: text.clone(),
                content: ParsedContent::System { text },
                raw_type,
                sub_type: packed_sub_type,
                was_zstd_compressed,
                group_sender_prefix,
            }
        }
        3 => parse_image_xml(raw_type, packed_sub_type, trimmed, packed_hints, was_zstd_compressed, group_sender_prefix),
        34 => parse_voice_xml(raw_type, packed_sub_type, trimmed, packed_hints, was_zstd_compressed, group_sender_prefix),
        43 => parse_video_xml(raw_type, packed_sub_type, trimmed, packed_hints, was_zstd_compressed, group_sender_prefix),
        47 => parse_emoji_xml(raw_type, packed_sub_type, trimmed, packed_hints, was_zstd_compressed, group_sender_prefix),
        48 => parse_location_xml(raw_type, packed_sub_type, trimmed, was_zstd_compressed, group_sender_prefix),
        50 => parse_call_xml(raw_type, packed_sub_type, trimmed, was_zstd_compressed, group_sender_prefix),
        49 => parse_appmsg_xml(raw_type, packed_sub_type, trimmed, packed_hints, was_zstd_compressed, group_sender_prefix),
        other => {
            let fallback_text = if trimmed.starts_with('<') {
                extract_xml_plain_text(trimmed)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| truncate_preview(trimmed, 120))
            } else if !trimmed.is_empty() {
                truncate_preview(trimmed, 120)
            } else {
                "无文本内容".to_owned()
            };
            let summary = format!("[未知消息类型: {other}] {fallback_text}");
            DecodedMessagePayload {
                kind: MessageKind::Unknown(other),
                text: summary.clone(),
                content: ParsedContent::Unknown {
                    raw_type: other,
                    summary,
                },
                raw_type: other,
                sub_type: packed_sub_type,
                was_zstd_compressed,
                group_sender_prefix,
            }
        }
    }
}

fn parse_image_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut md5 = None;
    let mut aes_key = None;
    let mut length = None;
    let mut thumb_length = None;

    if let Ok(doc) = parse_xml_tree(xml)
        && let Some(img) = doc.find_first("img")
    {
        md5 = img.attr("md5").map(str::to_owned);
        aes_key = img.attr("aeskey").map(str::to_owned);
        length = img.attr("length").and_then(|v| v.parse::<u64>().ok());
        thumb_length = img
            .attr("hdlength")
            .or_else(|| img.attr("thumblength"))
            .and_then(|v| v.parse::<u64>().ok());
    }
    let local_file_stem = packed_hints.and_then(|h| h.md5.clone());
    if md5.is_none() {
        md5.clone_from(&local_file_stem);
    }

    let text = match md5.as_deref() {
        Some(m) => format!("[图片 md5:{m}]"),
        None => "[图片]".to_owned(),
    };
    DecodedMessagePayload {
        kind: MessageKind::Image,
        text,
        content: ParsedContent::Image {
            md5,
            aes_key,
            length,
            thumb_length,
            local_file_stem,
        },
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_voice_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut length_ms = None;
    let mut voice_format = None;
    let mut client_msg_id = None;
    let mut xml_transcript = None;

    if let Ok(doc) = parse_xml_tree(xml) {
        if let Some(voice) = doc.find_first("voicemsg") {
            length_ms = voice.attr("voicelength").and_then(|v| v.parse::<u64>().ok());
            voice_format = voice.attr("voiceformat").and_then(|v| v.parse::<i32>().ok());
            client_msg_id = voice.attr("clientmsgid").map(str::to_owned);
            xml_transcript = extract_voice_transcript_from_voicemsg(voice);
        }
        if xml_transcript.is_none()
            && let Some(trans) = doc.find_first("voicetrans")
        {
            xml_transcript = extract_voice_transcript_from_voicetrans(trans);
        }
    }

    let transcript = packed_hints
        .and_then(|hints| hints.voice_transcript.clone())
        .or(xml_transcript);

    let text = match (length_ms, transcript.as_deref()) {
        (Some(ms), Some(trans)) => {
            let secs = ms.div_ceil(1000);
            format!("[语音 {secs}s] {}", truncate_preview(trans, 80))
        }
        (Some(ms), None) => {
            let secs = ms.div_ceil(1000);
            format!("[语音 {secs}s]")
        }
        (None, Some(trans)) => format!("[语音] {}", truncate_preview(trans, 80)),
        (None, None) => "[语音]".to_owned(),
    };
    DecodedMessagePayload {
        kind: MessageKind::Voice,
        text,
        content: ParsedContent::Voice {
            length_ms,
            voice_format,
            client_msg_id,
            transcript,
        },
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn extract_voice_transcript_from_voicemsg(voice: &XmlNode) -> Option<String> {
    for key in ["transtext", "voicetext", "audiotxt"] {
        if let Some(raw) = xml_attr_ignore_case(voice, key)
            && let Some(clean) = sanitize_voice_transcript(raw)
        {
            return Some(clean);
        }
    }
    None
}

fn extract_voice_transcript_from_voicetrans(trans: &XmlNode) -> Option<String> {
    if let Some(raw) = xml_attr_ignore_case(trans, "transtext")
        && let Some(clean) = sanitize_voice_transcript(raw)
    {
        return Some(clean);
    }
    if let Some(raw) = trans.child_text("transtext")
        && let Some(clean) = sanitize_voice_transcript(&raw)
    {
        return Some(clean);
    }
    trans
        .text_opt()
        .and_then(|raw| sanitize_voice_transcript(&raw))
}

fn xml_attr_ignore_case<'a>(node: &'a XmlNode, key: &str) -> Option<&'a str> {
    if let Some(exact) = node.attr(key) {
        return Some(exact);
    }
    node.attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn parse_video_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut md5 = None;
    let mut length = None;
    let mut play_length_sec = None;
    let mut thumb_length = None;

    if let Ok(doc) = parse_xml_tree(xml)
        && let Some(video) = doc.find_first("videomsg")
    {
        md5 = video.attr("md5").or_else(|| video.attr("newmd5")).map(str::to_owned);
        length = video.attr("length").and_then(|v| v.parse::<u64>().ok());
        play_length_sec = video.attr("playlength").and_then(|v| v.parse::<u64>().ok());
        thumb_length = video.attr("cdnthumblength").and_then(|v| v.parse::<u64>().ok());
    }
    if md5.is_none() {
        md5 = packed_hints.and_then(|h| h.md5.clone());
    }

    let text = match play_length_sec {
        Some(sec) => format!("[视频 {sec}s]"),
        None => "[视频]".to_owned(),
    };
    DecodedMessagePayload {
        kind: MessageKind::Video,
        text,
        content: ParsedContent::Video {
            md5,
            length,
            play_length_sec,
            thumb_length,
        },
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn normalize_md5_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn extract_emoji_md5_attr(emoji: &XmlNode) -> Option<String> {
    for key in ["md5", "MD5", "androidmd5"] {
        if let Some(val) = emoji.attr(key).and_then(normalize_md5_hex) {
            return Some(val);
        }
    }
    for (k, v) in &emoji.attrs {
        if (k.eq_ignore_ascii_case("md5") || k.eq_ignore_ascii_case("androidmd5"))
            && let Some(val) = normalize_md5_hex(v)
        {
            return Some(val);
        }
    }
    None
}

fn parse_emoji_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut md5 = None;
    let mut product_id = None;
    let mut width = None;
    let mut height = None;

    if let Ok(doc) = parse_xml_tree(xml)
        && let Some(emoji) = doc.find_first("emoji")
    {
        md5 = extract_emoji_md5_attr(emoji);
        product_id = emoji
            .attr("productid")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        width = emoji.attr("width").and_then(|v| v.parse::<u32>().ok());
        height = emoji.attr("height").and_then(|v| v.parse::<u32>().ok());
    }

    if md5.is_none() {
        md5 = packed_hints
            .and_then(|h| h.md5_candidates.first().cloned())
            .or_else(|| packed_hints.and_then(|h| h.md5.as_deref().and_then(normalize_md5_hex)));
    }

    // 严格只生成本地缓存索引键，绝不提取或请求微信 CDN URL。
    let local_cache_key = match (&product_id, &md5) {
        (Some(pid), Some(m)) => Some(format!("emoji/{pid}/{m}")),
        (None, Some(m)) => Some(format!("emoji/custom/{m}")),
        _ => None,
    };

    let mut details = Vec::new();
    if let Some(m) = &md5 {
        details.push(("md5".to_owned(), m.clone()));
    }
    if let Some(pid) = &product_id {
        details.push(("product_id".to_owned(), pid.clone()));
    }
    if let Some(key) = &local_cache_key {
        details.push(("local_cache_key".to_owned(), key.clone()));
    }

    let card = InfoCard {
        category: CardCategory::Emoji,
        title: "自定义表情".to_owned(),
        subtitle: local_cache_key.clone(),
        details,
    };
    let text = match md5.as_deref() {
        Some(m) => format!("[表情 {m}]"),
        None => "[表情]".to_owned(),
    };

    DecodedMessagePayload {
        kind: MessageKind::Emoji,
        text,
        content: ParsedContent::Emoji {
            md5,
            product_id,
            local_cache_key,
            width,
            height,
            card,
        },
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_location_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut label = String::new();
    let mut poiname = String::new();
    let mut lat = String::new();
    let mut lon = String::new();
    let mut scale = String::new();

    if let Ok(doc) = parse_xml_tree(xml)
        && let Some(loc) = doc.find_first("location")
    {
        loc.attr("label").unwrap_or_default().clone_into(&mut label);
        loc.attr("poiname").unwrap_or_default().clone_into(&mut poiname);
        loc.attr("x").unwrap_or_default().clone_into(&mut lat);
        loc.attr("y").unwrap_or_default().clone_into(&mut lon);
        loc.attr("scale").unwrap_or_default().clone_into(&mut scale);
    }

    let title = if !poiname.is_empty() {
        poiname
    } else if !label.is_empty() {
        label.clone()
    } else {
        "位置信息".to_owned()
    };
    let subtitle = (!label.is_empty() && label != title).then_some(label);
    let mut details = Vec::new();
    if !lat.is_empty() && !lon.is_empty() {
        details.push(("坐标".to_owned(), format!("{lat}, {lon}")));
    }
    if !scale.is_empty() {
        details.push(("缩放".to_owned(), scale));
    }

    let text = format!("[位置] {title}");
    let card = InfoCard {
        category: CardCategory::Location,
        title,
        subtitle,
        details,
    };

    DecodedMessagePayload {
        kind: MessageKind::Location,
        text,
        content: ParsedContent::Card(card),
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_call_xml(
    raw_type: i32,
    sub_type: i32,
    xml: &str,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let mut call_type = "语音/视频通话".to_owned();
    let mut duration_or_msg = None;

    if let Ok(doc) = parse_xml_tree(xml) {
        if let Some(bubble) = doc.find_first("VoIPBubbleMsg") {
            if let Some(msg) = bubble.child_text("msg").filter(|s| !s.is_empty()) {
                duration_or_msg = Some(msg);
            }
            if let Some(rt) = bubble.child_text("room_type") {
                if rt == "1" {
                    "语音通话".clone_into(&mut call_type);
                } else if rt == "0" {
                    "视频通话".clone_into(&mut call_type);
                }
            }
        } else if let Some(invite) = doc.find_first("voipinvitemsg") {
            if invite.child_text("invite_type").as_deref() == Some("1") {
                "语音通话".clone_into(&mut call_type);
            } else {
                "视频通话".clone_into(&mut call_type);
            }
        }
    }

    let mut details = Vec::new();
    if let Some(desc) = &duration_or_msg {
        details.push(("状态".to_owned(), desc.clone()));
    }
    let text = match &duration_or_msg {
        Some(desc) => format!("[通话] {call_type} - {desc}"),
        None => format!("[通话] {call_type}"),
    };
    let card = InfoCard {
        category: CardCategory::Call,
        title: call_type,
        subtitle: duration_or_msg,
        details,
    };

    DecodedMessagePayload {
        kind: MessageKind::Call,
        text,
        content: ParsedContent::Card(card),
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_appmsg_xml(
    raw_type: i32,
    packed_sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    parse_appmsg_xml_inner(
        raw_type,
        packed_sub_type,
        xml,
        packed_hints,
        was_zstd_compressed,
        group_sender_prefix,
        true,
    )
}

fn parse_appmsg_xml_inner(
    raw_type: i32,
    packed_sub_type: i32,
    xml: &str,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
    allow_quote_recurse: bool,
) -> DecodedMessagePayload {
    let Ok(doc) = parse_xml_tree(xml) else {
        return build_unknown_payload(
            raw_type,
            packed_sub_type,
            format!(
                "[未知消息类型: {raw_type}] XML 解析降级: {}",
                truncate_preview(xml, 120)
            ),
            was_zstd_compressed,
            group_sender_prefix,
        );
    };

    let Some(appmsg) = doc.find_first("appmsg") else {
        let fallback = extract_xml_plain_text(xml)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| truncate_preview(xml, 120));
        return build_unknown_payload(
            raw_type,
            packed_sub_type,
            format!("[未知消息类型: {raw_type}] {fallback}"),
            was_zstd_compressed,
            group_sender_prefix,
        );
    };

    let app_type = appmsg
        .child_text("type")
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(packed_sub_type);
    let title = appmsg.child_text("title").unwrap_or_default();
    let des = appmsg.child_text("des");
    let url = appmsg.child_text("url");

    match app_type {
        3..=5 => parse_appmsg_link(raw_type, app_type, title, des, url, &doc, was_zstd_compressed, group_sender_prefix),
        6 => parse_appmsg_file(raw_type, app_type, title, appmsg, packed_hints, was_zstd_compressed, group_sender_prefix),
        19 => parse_merged_forward_appmsg(raw_type, app_type, &title, appmsg, was_zstd_compressed, group_sender_prefix),
        33 | 36 => parse_appmsg_miniprogram(raw_type, app_type, title, appmsg, was_zstd_compressed, group_sender_prefix),
        57 if allow_quote_recurse => parse_appmsg_quote(raw_type, app_type, title, appmsg, was_zstd_compressed, group_sender_prefix),
        57 => {
            let summary = if title.is_empty() || contains_xml_or_sensitive_markers(&title) {
                "[引用消息]".to_owned()
            } else {
                format!("[引用消息] {title}")
            };
            DecodedMessagePayload {
                kind: MessageKind::Quote,
                text: summary.clone(),
                content: ParsedContent::Quote {
                    text: summary,
                    quoted_sender: None,
                    quoted_content: String::new(),
                    quoted_server_id: None,
                    quoted_type: None,
                },
                raw_type,
                sub_type: app_type,
                was_zstd_compressed,
                group_sender_prefix,
            }
        }
        2000 => parse_appmsg_transfer(raw_type, app_type, title, appmsg, was_zstd_compressed, group_sender_prefix),
        2001 => parse_appmsg_red_packet(raw_type, app_type, title, appmsg, was_zstd_compressed, group_sender_prefix),
        other_sub => {
            let clean = if title.is_empty() {
                des.unwrap_or_else(|| "未知扩展卡片".to_owned())
            } else {
                title
            };
            build_unknown_payload(
                other_sub,
                other_sub,
                format!("[未知扩展类型: {raw_type}/{other_sub}] {clean}"),
                was_zstd_compressed,
                group_sender_prefix,
            )
        }
    }
}

fn build_unknown_payload(
    raw_type: i32,
    sub_type: i32,
    summary: String,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    DecodedMessagePayload {
        kind: MessageKind::Unknown(raw_type),
        text: summary.clone(),
        content: ParsedContent::Unknown { raw_type, summary },
        raw_type,
        sub_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_appmsg_link(
    raw_type: i32,
    app_type: i32,
    title: String,
    des: Option<String>,
    url: Option<String>,
    doc: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let clean_title = if title.is_empty() {
        "链接".to_owned()
    } else {
        title
    };
    let source_name = doc
        .find_first("appinfo")
        .and_then(|a| a.child_text("appname"))
        .filter(|s| !s.is_empty());
    let mut details = Vec::new();
    if let Some(u) = &url {
        details.push(("url".to_owned(), u.clone()));
    }
    if let Some(src) = &source_name {
        details.push(("来源".to_owned(), src.clone()));
    }
    let card = InfoCard {
        category: CardCategory::Link,
        title: clean_title.clone(),
        subtitle: des.clone(),
        details,
    };
    let text = format!("[链接] {clean_title}");
    DecodedMessagePayload {
        kind: MessageKind::Link,
        text,
        content: ParsedContent::Link {
            title: clean_title,
            description: des,
            url,
            source_name,
            card,
        },
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_appmsg_file(
    raw_type: i32,
    app_type: i32,
    title: String,
    appmsg: &XmlNode,
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let file_name = if title.is_empty() {
        packed_hints
            .and_then(|h| h.file_name.clone())
            .unwrap_or_else(|| "未命名文件".to_owned())
    } else {
        title
    };
    let appattach = appmsg.find_first("appattach");
    let size_bytes = appattach
        .and_then(|a| a.child_text("totallen"))
        .and_then(|v| v.parse::<u64>().ok());
    let ext = appattach
        .and_then(|a| a.child_text("fileext"))
        .filter(|s| !s.is_empty());
    let md5 = appmsg
        .find_first("md5")
        .and_then(XmlNode::text_opt)
        .or_else(|| packed_hints.and_then(|h| h.md5.clone()));
    let text = format!("[文件] {file_name}");
    DecodedMessagePayload {
        kind: MessageKind::File,
        text,
        content: ParsedContent::File {
            file_name,
            size_bytes,
            ext,
            md5,
        },
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_appmsg_miniprogram(
    raw_type: i32,
    app_type: i32,
    title: String,
    appmsg: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let weapp = appmsg.find_first("weappinfo");
    let source_name = appmsg
        .child_text("sourcedisplayname")
        .or_else(|| weapp.and_then(|w| w.child_text("sourcedisplayname")));
    let appid = weapp.and_then(|w| w.child_text("appid"));
    let pagepath = weapp.and_then(|w| w.child_text("pagepath"));
    let clean_title = if title.is_empty() {
        source_name.clone().unwrap_or_else(|| "小程序".to_owned())
    } else {
        title
    };
    let mut details = Vec::new();
    if let Some(id) = appid {
        details.push(("appid".to_owned(), id));
    }
    if let Some(path) = pagepath {
        details.push(("pagepath".to_owned(), path));
    }
    let card = InfoCard {
        category: CardCategory::MiniProgram,
        title: clean_title.clone(),
        subtitle: source_name,
        details,
    };
    let text = format!("[小程序] {clean_title}");
    DecodedMessagePayload {
        kind: MessageKind::MiniProgram,
        text,
        content: ParsedContent::Card(card),
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_appmsg_quote(
    raw_type: i32,
    app_type: i32,
    title: String,
    appmsg: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let refer = appmsg.find_first("refermsg");
    let quoted_sender = refer
        .and_then(|r| r.child_text("displayname"))
        .filter(|s| !s.is_empty());
    let raw_quoted_content = refer
        .and_then(|r| r.child_text("content"))
        .unwrap_or_default();
    let quoted_server_id = refer
        .and_then(|r| r.child_text("svrid"))
        .and_then(|v| v.parse::<i64>().ok());
    let quoted_type = refer
        .and_then(|r| r.child_text("type"))
        .and_then(|v| v.parse::<i32>().ok());
    let quoted_content = summarize_quoted_content(quoted_type, &raw_quoted_content);
    let clean_text = if title.is_empty() || contains_xml_or_sensitive_markers(&title) {
        "[引用消息]".to_owned()
    } else {
        title
    };
    let display = match &quoted_sender {
        Some(sender) => format!("{clean_text} (引用 {sender}: {quoted_content})"),
        None => clean_text.clone(),
    };
    DecodedMessagePayload {
        kind: MessageKind::Quote,
        text: display,
        content: ParsedContent::Quote {
            text: clean_text,
            quoted_sender,
            quoted_content,
            quoted_server_id,
            quoted_type,
        },
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn summarize_quoted_content(quoted_type: Option<i32>, raw_content: &str) -> String {
    let trimmed = raw_content.trim();
    let xml_candidate = split_group_sender_prefix(trimmed).1.trim();

    match quoted_type {
        Some(3) => "[图片]".to_owned(),
        Some(34) => {
            if let Ok(doc) = parse_xml_tree(xml_candidate)
                && let Some(voice) = doc.find_first("voicemsg")
                && let Some(ms) = voice
                    .attr("voicelength")
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|&ms| ms > 0)
            {
                let secs = ms.div_ceil(1000);
                return format!("[语音 {secs}s]");
            }
            "[语音]".to_owned()
        }
        Some(43) => "[视频]".to_owned(),
        Some(47) => "[表情]".to_owned(),
        Some(48) => {
            if let Ok(doc) = parse_xml_tree(xml_candidate)
                && let Some(loc) = doc.find_first("location")
            {
                let place = loc
                    .attr("poiname")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| loc.attr("label").map(str::trim).filter(|s| !s.is_empty()));
                if let Some(name) = place
                    && !contains_xml_or_sensitive_markers(name)
                {
                    return format!("[位置] {name}");
                }
            }
            "[位置]".to_owned()
        }
        Some(49) => {
            if xml_candidate.to_ascii_lowercase().contains("<appmsg") {
                let decoded = parse_appmsg_xml_inner(49, 0, xml_candidate, None, false, None, false);
                if !matches!(decoded.kind, MessageKind::Unknown(_))
                    && !decoded.text.trim().is_empty()
                    && !contains_xml_or_sensitive_markers(&decoded.text)
                {
                    return decoded.text;
                }
            }
            sanitize_quoted_fallback(trimmed, xml_candidate)
        }
        _ => {
            if contains_xml_or_sensitive_markers(trimmed) {
                sanitize_quoted_fallback(trimmed, xml_candidate)
            } else {
                raw_content.to_owned()
            }
        }
    }
}

fn contains_xml_or_sensitive_markers(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("<?xml")
        || lower.contains("<msg")
        || lower.contains("</msg>")
        || lower.contains("<appmsg")
        || lower.contains("aeskey")
        || lower.contains("<img")
        || lower.contains("<videomsg")
        || lower.contains("<voicemsg")
        || lower.contains("<emoji")
        || lower.contains("<location")
        || (text.trim_start().starts_with('<') && text.contains('>'))
}

fn sanitize_quoted_fallback(trimmed: &str, xml_candidate: &str) -> String {
    if xml_candidate.contains('<')
        && let Some(plain) = extract_xml_plain_text(xml_candidate)
    {
        let clean = plain.trim();
        if !clean.is_empty() && !contains_xml_or_sensitive_markers(clean) {
            return truncate_preview(clean, 200);
        }
    }
    if !trimmed.is_empty() && !contains_xml_or_sensitive_markers(trimmed) {
        return trimmed.to_owned();
    }
    "[引用消息]".to_owned()
}

fn parse_appmsg_transfer(
    raw_type: i32,
    app_type: i32,
    title: String,
    appmsg: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let pay = appmsg.find_first("wcpayinfo");
    let fee = pay
        .and_then(|p| p.child_text("feedesc"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if title.is_empty() {
                "微信转账".to_owned()
            } else {
                title
            }
        });
    let memo = pay
        .and_then(|p| p.child_text("pay_memo"))
        .filter(|s| !s.is_empty());
    let mut details = Vec::new();
    if let Some(sub) = pay.and_then(|p| p.child_text("paysubtype")) {
        details.push(("paysubtype".to_owned(), sub));
    }
    if let Some(tid) = pay.and_then(|p| p.child_text("transferid")) {
        details.push(("transfer_id".to_owned(), tid));
    }
    let card = InfoCard {
        category: CardCategory::Transfer,
        title: fee.clone(),
        subtitle: memo.clone(),
        details,
    };
    let text = match memo {
        Some(m) => format!("[转账] {fee} ({m})"),
        None => format!("[转账] {fee}"),
    };
    DecodedMessagePayload {
        kind: MessageKind::Transfer,
        text,
        content: ParsedContent::Card(card),
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_appmsg_red_packet(
    raw_type: i32,
    app_type: i32,
    title: String,
    appmsg: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let pay = appmsg.find_first("wcpayinfo");
    let sender_title = pay
        .and_then(|p| p.child_text("sendertitle"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if title.is_empty() {
                "微信红包".to_owned()
            } else {
                title
            }
        });
    let receiver_title = pay
        .and_then(|p| p.child_text("receivertitle"))
        .filter(|s| !s.is_empty());
    let mut details = Vec::new();
    if let Some(scene) = pay.and_then(|p| p.child_text("sceneid")) {
        details.push(("scene_id".to_owned(), scene));
    }
    let card = InfoCard {
        category: CardCategory::RedPacket,
        title: sender_title.clone(),
        subtitle: receiver_title,
        details,
    };
    let text = format!("[红包] {sender_title}");
    DecodedMessagePayload {
        kind: MessageKind::RedPacket,
        text,
        content: ParsedContent::Card(card),
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn parse_merged_forward_appmsg(
    raw_type: i32,
    app_type: i32,
    title: &str,
    appmsg: &XmlNode,
    was_zstd_compressed: bool,
    group_sender_prefix: Option<String>,
) -> DecodedMessagePayload {
    let clean_title = if title.is_empty() {
        "聊天记录".to_owned()
    } else {
        title.to_owned()
    };
    let mut items = Vec::new();
    let mut truncated_by_depth = false;

    if let Some(recorditem) = appmsg.find_first("recorditem") {
        if let Some(recordinfo) = recorditem.find_first("recordinfo") {
            extract_recordinfo_items(recordinfo, 0, &mut items, &mut truncated_by_depth);
        } else {
            let inner_xml = recorditem.all_text();
            if inner_xml.contains('<')
                && let Ok(inner_doc) = parse_xml_tree(&inner_xml)
                && let Some(recordinfo) = inner_doc.find_first("recordinfo")
            {
                extract_recordinfo_items(recordinfo, 0, &mut items, &mut truncated_by_depth);
            }
        }
    }

    let text = format!("[合并转发] {clean_title} ({}条)", items.len());
    DecodedMessagePayload {
        kind: MessageKind::MergedForward,
        text,
        content: ParsedContent::MergedForward {
            title: clean_title,
            items,
            truncated_by_depth,
        },
        raw_type,
        sub_type: app_type,
        was_zstd_compressed,
        group_sender_prefix,
    }
}

fn extract_xml_attr_or_child(node: &XmlNode, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = node.attr(key).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(val.to_owned());
        }
        for (k, v) in &node.attrs {
            if k.eq_ignore_ascii_case(key) && !v.trim().is_empty() {
                return Some(v.trim().to_owned());
            }
        }
        if let Some(val) = node.child_text(key) {
            return Some(val);
        }
        for child in &node.children {
            if child.name.eq_ignore_ascii_case(key)
                && let Some(val) = child.text_opt()
            {
                return Some(val);
            }
        }
    }
    None
}

fn contains_url_or_unsafe_scheme(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.contains("http://") || lower.contains("https://") || lower.contains("://")
}

fn sanitize_record_data_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.contains("..")
        || contains_url_or_unsafe_scheme(trimmed)
    {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        .then(|| trimmed.to_owned())
}

fn sanitize_record_media_ext(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed.len() > 10 || contains_url_or_unsafe_scheme(trimmed) {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric())
        .then(|| trimmed.to_ascii_lowercase())
}

struct ForwardedSubmediaMeta {
    media_md5: Option<String>,
    thumb_md5: Option<String>,
    data_id: Option<String>,
    file_size: Option<u64>,
    media_ext: Option<String>,
}

fn extract_forwarded_submedia_fields(dataitem: &XmlNode) -> ForwardedSubmediaMeta {
    let emoji_node = dataitem.find_first("emoji");
    let media_md5 = extract_xml_attr_or_child(dataitem, &["fullmd5", "md5", "hdmd5"])
        .as_deref()
        .and_then(normalize_md5_hex)
        .or_else(|| emoji_node.and_then(extract_emoji_md5_attr));
    let thumb_md5 =
        extract_xml_attr_or_child(dataitem, &["thumbfullmd5", "thumbmd5", "cdnthumbmd5"])
            .as_deref()
            .and_then(normalize_md5_hex);
    let data_id =
        extract_xml_attr_or_child(dataitem, &["dataid"]).as_deref().and_then(sanitize_record_data_id);
    let file_size = extract_xml_attr_or_child(dataitem, &["datasize", "fullsize", "size"])
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    let media_ext = extract_xml_attr_or_child(dataitem, &["datafmt", "ext", "fileext"])
        .as_deref()
        .and_then(sanitize_record_media_ext);
    ForwardedSubmediaMeta {
        media_md5,
        thumb_md5,
        data_id,
        file_size,
        media_ext,
    }
}

fn extract_recordinfo_items(
    recordinfo: &XmlNode,
    depth: usize,
    out: &mut Vec<ForwardedItem>,
    truncated_by_depth: &mut bool,
) {
    if depth >= MAX_FORWARD_DEPTH {
        *truncated_by_depth = true;
        return;
    }

    let Some(datalist) = recordinfo.find_first("datalist") else {
        return;
    };
    for dataitem in datalist.children_named("dataitem") {
        let sender_name = dataitem
            .child_text("sourcename")
            .unwrap_or_else(|| "未知发送者".to_owned());
        let timestamp_label = dataitem.child_text("sourcetime").unwrap_or_default();
        let data_type = dataitem
            .attr("datatype")
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(1);
        let title = dataitem.child_text("datatitle").unwrap_or_default();
        let desc = dataitem.child_text("datadesc").unwrap_or_default();
        let submedia = extract_forwarded_submedia_fields(dataitem);

        let (kind, summary) = match data_type {
            1 => (MessageKind::Text, desc.clone()),
            2 => (MessageKind::Image, "[图片]".to_owned()),
            3 => (MessageKind::Voice, "[语音]".to_owned()),
            4 => (MessageKind::Video, "[视频]".to_owned()),
            5 => (
                MessageKind::Link,
                if title.is_empty() {
                    "[链接]".to_owned()
                } else {
                    format!("[链接] {title}")
                },
            ),
            8 => (
                MessageKind::File,
                if title.is_empty() {
                    "[文件]".to_owned()
                } else {
                    format!("[文件] {title}")
                },
            ),
            17 => (
                MessageKind::MergedForward,
                if title.is_empty() {
                    "[合并转发]".to_owned()
                } else {
                    format!("[合并转发] {title}")
                },
            ),
            47 => (
                MessageKind::Emoji,
                if title.is_empty() {
                    "[表情]".to_owned()
                } else {
                    format!("[表情] {title}")
                },
            ),
            other => (
                MessageKind::Unknown(other),
                if !desc.is_empty() {
                    desc.clone()
                } else if !title.is_empty() {
                    title.clone()
                } else {
                    format!("[转发条目:{other}]")
                },
            ),
        };

        let mut children = Vec::new();
        if let Some(nested_info) = dataitem.find_first("recordinfo") {
            extract_recordinfo_items(nested_info, depth + 1, &mut children, truncated_by_depth);
        } else if let Some(nested_xml) = dataitem
            .child_text("recordxml")
            .or_else(|| dataitem.child_text("recorditem"))
            && nested_xml.contains('<')
            && let Ok(nested_doc) = parse_xml_tree(&nested_xml)
            && let Some(nested_info) = nested_doc.find_first("recordinfo")
        {
            extract_recordinfo_items(nested_info, depth + 1, &mut children, truncated_by_depth);
        }

        out.push(ForwardedItem {
            sender_name,
            timestamp_label,
            data_type,
            kind,
            summary,
            media_md5: submedia.media_md5,
            thumb_md5: submedia.thumb_md5,
            data_id: submedia.data_id,
            file_size: submedia.file_size,
            media_ext: submedia.media_ext,
            children,
        });
    }
}

/// 尝试将 `Protobuf` 线格式消息体（或内嵌 `XML`/文本）解包为结构化消息。
fn try_decode_protobuf_payload(
    raw_type: i32,
    packed_sub_type: i32,
    bytes: &[u8],
    packed_hints: Option<&PackedInfoHints>,
    was_zstd_compressed: bool,
) -> Option<DecodedMessagePayload> {
    let strings = collect_protobuf_utf8_strings(bytes, 0);
    if strings.is_empty() {
        return None;
    }

    if let Some(xml) = strings.iter().find(|s| s.trim_start().starts_with('<')) {
        return Some(decode_text_or_xml(
            raw_type,
            packed_sub_type,
            xml,
            packed_hints,
            was_zstd_compressed,
            None,
        ));
    }

    let joined = strings.join(" | ");
    if raw_type == 1 {
        return Some(DecodedMessagePayload {
            kind: MessageKind::Text,
            text: joined.clone(),
            content: ParsedContent::Text { text: joined },
            raw_type,
            sub_type: packed_sub_type,
            was_zstd_compressed,
            group_sender_prefix: None,
        });
    }

    let summary = format!("[未知消息类型: {raw_type}] Protobuf: {}", truncate_preview(&joined, 120));
    Some(DecodedMessagePayload {
        kind: MessageKind::Unknown(raw_type),
        text: summary.clone(),
        content: ParsedContent::Unknown { raw_type, summary },
        raw_type,
        sub_type: packed_sub_type,
        was_zstd_compressed,
        group_sender_prefix: None,
    })
}

/// 从 `Protobuf` `packed_info_data` 中提取可读文件名、`MD5` 提示与微信 4.x 本地语音转文字缓存。
#[must_use]
pub fn extract_packed_info_hints(bytes: &[u8]) -> PackedInfoHints {
    let voice_transcript = extract_voice_transcript_from_packed_info(bytes);
    let strings = collect_protobuf_utf8_strings(bytes, 0);
    let mut hints = PackedInfoHints {
        voice_transcript,
        ..PackedInfoHints::default()
    };
    for s in strings {
        if let Some(norm_md5) = normalize_md5_hex(&s) {
            if hints.md5.is_none() {
                hints.md5 = Some(norm_md5.clone());
            }
            if !hints.md5_candidates.contains(&norm_md5) {
                hints.md5_candidates.push(norm_md5);
            }
        } else if hints.file_name.is_none() && s.contains('.') && !s.contains('<') && s.len() <= 255 {
            hints.file_name = Some(s.clone());
        }
        hints.strings.push(s);
    }
    hints
}

/// 严格按微信 4.x `packed_info_data` 的 Protobuf 字段路径提取语音转文字缓存：
/// 优先 `field 5 -> field 2`（必要时兼容 `field 5` 直接文本），次选 `field 14 -> field 2`，并自动处理 `Zstd` 前缀。
#[must_use]
pub fn extract_voice_transcript_from_packed_info(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let decompressed_owned;
    let payload = if bytes.starts_with(&ZSTD_MAGIC) {
        decompressed_owned = decompress_zstd(bytes).ok()?;
        decompressed_owned.as_slice()
    } else {
        bytes
    };

    let top_fields = parse_strict_protobuf_len_fields(payload)?;
    for target_field in [5_u64, 14_u64] {
        for &(field_num, slice) in &top_fields {
            if field_num != target_field {
                continue;
            }
            if let Some(text) = extract_nested_protobuf_utf8_field(slice, 2) {
                return Some(text);
            }
            if target_field == 5
                && let Ok(direct) = std::str::from_utf8(slice)
                && let Some(clean) = sanitize_voice_transcript(direct)
            {
                return Some(clean);
            }
        }
    }
    None
}

/// 清洗语音转文字正文：归一化换行并拦截空串、控制字符、原始 XML、敏感密钥/外链标记与纯 32 位 MD5。
#[must_use]
pub fn sanitize_voice_transcript(raw: &str) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return None;
    }
    if trimmed.starts_with('<') && trimmed.contains('>') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if [
        "aeskey=",
        "cdnurl=",
        "cdnaeskey=",
        "authkey=",
        "encrypt_key=",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return None;
    }
    if normalize_md5_hex(trimmed).is_some() {
        return None;
    }
    Some(truncate_utf8_to_bytes(trimmed, MAX_VOICE_TRANSCRIPT_BYTES).to_owned())
}

fn truncate_utf8_to_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = 0_usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    &text[..end]
}

fn extract_nested_protobuf_utf8_field(nested_bytes: &[u8], target_sub_field: u64) -> Option<String> {
    let sub_fields = parse_strict_protobuf_len_fields(nested_bytes)?;
    for (field_num, slice) in sub_fields {
        if field_num != target_sub_field {
            continue;
        }
        if let Ok(raw) = std::str::from_utf8(slice)
            && let Some(clean) = sanitize_voice_transcript(raw)
        {
            return Some(clean);
        }
    }
    None
}

fn parse_strict_protobuf_len_fields(bytes: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    if bytes.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0_usize;
    let mut valid_fields = 0_usize;

    while pos < bytes.len() {
        let (tag, next_pos) = read_varint(bytes, pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 0 || field_num > 536_870_911 {
            return None;
        }
        pos = next_pos;

        match wire_type {
            0 => {
                let (_, np) = read_varint(bytes, pos)?;
                pos = np;
                valid_fields += 1;
            }
            1 => {
                let end = pos.checked_add(8)?;
                if end > bytes.len() {
                    return None;
                }
                pos = end;
                valid_fields += 1;
            }
            2 => {
                let (len_u64, np) = read_varint(bytes, pos)?;
                let len = usize::try_from(len_u64).ok()?;
                let end = np.checked_add(len)?;
                if end > bytes.len() {
                    return None;
                }
                out.push((field_num, &bytes[np..end]));
                pos = end;
                valid_fields += 1;
            }
            5 => {
                let end = pos.checked_add(4)?;
                if end > bytes.len() {
                    return None;
                }
                pos = end;
                valid_fields += 1;
            }
            _ => return None,
        }
    }

    (valid_fields > 0).then_some(out)
}

const MAX_PROTOBUF_DEPTH: usize = 6;

fn collect_protobuf_utf8_strings(bytes: &[u8], depth: usize) -> Vec<String> {
    if depth >= MAX_PROTOBUF_DEPTH || bytes.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut valid_fields = 0usize;

    while pos < bytes.len() {
        let Some((tag, next_pos)) = read_varint(bytes, pos) else {
            return if valid_fields > 0 { out } else { Vec::new() };
        };
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 0 {
            return Vec::new();
        }
        pos = next_pos;

        match wire_type {
            0 => {
                let Some((_, np)) = read_varint(bytes, pos) else {
                    return Vec::new();
                };
                pos = np;
                valid_fields += 1;
            }
            1 => {
                if pos.checked_add(8).is_none_or(|end| end > bytes.len()) {
                    return Vec::new();
                }
                pos += 8;
                valid_fields += 1;
            }
            2 => {
                let Some((len_u64, np)) = read_varint(bytes, pos) else {
                    return Vec::new();
                };
                let Ok(len) = usize::try_from(len_u64) else {
                    return Vec::new();
                };
                let Some(end) = np.checked_add(len) else {
                    return Vec::new();
                };
                if end > bytes.len() {
                    return Vec::new();
                }
                let slice = &bytes[np..end];
                extract_protobuf_len_delimited_strings(slice, depth, &mut out);
                pos = end;
                valid_fields += 1;
            }
            5 => {
                if pos.checked_add(4).is_none_or(|end| end > bytes.len()) {
                    return Vec::new();
                }
                pos += 4;
                valid_fields += 1;
            }
            _ => return Vec::new(),
        }
    }

    out
}

fn extract_protobuf_len_delimited_strings(slice: &[u8], depth: usize, out: &mut Vec<String>) {
    if slice.is_empty() {
        return;
    }
    let looks_like_xml = slice.trim_ascii_start().starts_with(b"<");
    let has_ctrl_byte = slice.iter().any(|&b| b < 0x20);
    let utf8_text = std::str::from_utf8(slice).ok();

    if !looks_like_xml
        && let Some(nested) = parse_strict_protobuf_utf8_strings(slice, depth + 1)
        && !nested.is_empty()
        && (utf8_text.is_none()
            || has_ctrl_byte
            || nested.len() >= 2
            || nested
                .iter()
                .any(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())))
    {
        out.extend(nested);
        return;
    }

    if let Some(text) = utf8_text {
        let clean = text.trim();
        if !clean.is_empty()
            && clean
                .chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\r' || c == '\t')
        {
            out.push(clean.to_owned());
        } else {
            out.extend(collect_protobuf_utf8_strings(slice, depth + 1));
        }
    } else {
        out.extend(collect_protobuf_utf8_strings(slice, depth + 1));
    }
}

/// 严格校验整个字节切片是否完全符合合法嵌套 Protobuf 线格式，并在完整消费时返回提取出的 UTF-8 字符串列表。
fn parse_strict_protobuf_utf8_strings(bytes: &[u8], depth: usize) -> Option<Vec<String>> {
    if depth >= MAX_PROTOBUF_DEPTH || bytes.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut valid_fields = 0usize;

    while pos < bytes.len() {
        let (tag, next_pos) = read_varint(bytes, pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 0 || field_num > 536_870_911 {
            return None;
        }
        pos = next_pos;

        match wire_type {
            0 => {
                let (_, np) = read_varint(bytes, pos)?;
                pos = np;
                valid_fields += 1;
            }
            1 => {
                let end = pos.checked_add(8)?;
                if end > bytes.len() {
                    return None;
                }
                pos = end;
                valid_fields += 1;
            }
            2 => {
                let (len_u64, np) = read_varint(bytes, pos)?;
                let len = usize::try_from(len_u64).ok()?;
                let end = np.checked_add(len)?;
                if end > bytes.len() {
                    return None;
                }
                let slice = &bytes[np..end];
                extract_protobuf_len_delimited_strings(slice, depth, &mut out);
                pos = end;
                valid_fields += 1;
            }
            5 => {
                let end = pos.checked_add(4)?;
                if end > bytes.len() {
                    return None;
                }
                pos = end;
                valid_fields += 1;
            }
            _ => return None,
        }
    }

    (valid_fields > 0).then_some(out)
}

fn read_varint(bytes: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        idx += 1;
        val |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Some((val, idx));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

const MAX_XML_DEPTH: usize = 128;

#[derive(Debug, Clone)]
struct XmlNode {
    name: String,
    attrs: BTreeMap<String, String>,
    text: String,
    children: Vec<XmlNode>,
}

impl Drop for XmlNode {
    fn drop(&mut self) {
        if self.children.is_empty() {
            return;
        }
        let mut stack = std::mem::take(&mut self.children);
        while let Some(mut node) = stack.pop() {
            stack.append(&mut node.children);
        }
    }
}

impl XmlNode {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    fn text_opt(&self) -> Option<String> {
        let trimmed = self.text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    fn child_text(&self, name: &str) -> Option<String> {
        self.children
            .iter()
            .find(|c| c.name == name)
            .and_then(XmlNode::text_opt)
    }

    fn find_first(&self, target: &str) -> Option<&Self> {
        if self.name == target {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_first(target) {
                return Some(found);
            }
        }
        None
    }

    fn children_named(&self, target: &str) -> impl Iterator<Item = &Self> {
        self.children.iter().filter(move |c| c.name == target)
    }

    fn all_text(&self) -> String {
        let mut buf = self.text.clone();
        for child in &self.children {
            if !buf.is_empty() && !child.text.is_empty() {
                buf.push(' ');
            }
            buf.push_str(&child.all_text());
        }
        buf
    }
}

fn parse_xml_tree(xml: &str) -> Result<XmlNode, DbError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlNode> = vec![XmlNode {
        name: "__root__".to_owned(),
        attrs: BTreeMap::new(),
        text: String::new(),
        children: Vec::new(),
    }];

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if stack.len() > MAX_XML_DEPTH {
                    return Err(DbError::InvalidArgument(format!(
                        "XML 嵌套深度超过安全上限 ({MAX_XML_DEPTH})"
                    )));
                }
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let mut attrs = BTreeMap::new();
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let v = attr
                        .decode_and_unescape_value(reader.decoder())
                        .map_or_else(
                            |_| String::from_utf8_lossy(attr.value.as_ref()).into_owned(),
                            std::borrow::Cow::into_owned,
                        );
                    attrs.insert(k, v);
                }
                stack.push(XmlNode {
                    name,
                    attrs,
                    text: String::new(),
                    children: Vec::new(),
                });
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let mut attrs = BTreeMap::new();
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let v = attr
                        .decode_and_unescape_value(reader.decoder())
                        .map_or_else(
                            |_| String::from_utf8_lossy(attr.value.as_ref()).into_owned(),
                            std::borrow::Cow::into_owned,
                        );
                    attrs.insert(k, v);
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode {
                        name,
                        attrs,
                        text: String::new(),
                        children: Vec::new(),
                    });
                }
            }
            Ok(Event::Text(e)) => {
                let decoded = e.unescape().map_or_else(
                    |_| String::from_utf8_lossy(e.as_ref()).into_owned(),
                    std::borrow::Cow::into_owned,
                );
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&decoded);
                }
            }
            Ok(Event::CData(e)) => {
                let text = String::from_utf8_lossy(e.as_ref()).into_owned();
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&text);
                }
            }
            Ok(Event::End(_)) => {
                if stack.len() > 1
                    && let Some(node) = stack.pop()
                    && let Some(parent) = stack.last_mut()
                {
                    parent.children.push(node);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => return Err(DbError::InvalidArgument(format!("XML 解析失败: {err}"))),
        }
    }

    if stack.len() != 1 {
        return Err(DbError::InvalidArgument("XML 标签未闭合".to_owned()));
    }
    stack
        .pop()
        .ok_or_else(|| DbError::InvalidArgument("空 XML 树".to_owned()))
}

fn extract_xml_plain_text(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut parts = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Text(e)) => {
                let s = e.unescape().map_or_else(
                    |_| String::from_utf8_lossy(e.as_ref()).into_owned(),
                    std::borrow::Cow::into_owned,
                );
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_owned());
                }
            }
            Ok(Event::CData(e)) => {
                let s = String::from_utf8_lossy(e.as_ref()).into_owned();
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_owned());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wechat4_packed_info_with_stem(stem: &str) -> Vec<u8> {
        let stem_bytes = stem.as_bytes();
        let mut inner = Vec::with_capacity(2 + stem_bytes.len());
        inner.push(0x0a); // field 1, wire_type 2
        inner.push(u8::try_from(stem_bytes.len()).unwrap_or(0));
        inner.extend_from_slice(stem_bytes);

        let mut outer = Vec::with_capacity(2 + inner.len());
        outer.push(0x1a); // field 3, wire_type 2
        outer.push(u8::try_from(inner.len()).unwrap_or(0));
        outer.extend_from_slice(&inner);
        outer
    }

    #[test]
    fn extract_packed_info_nested_field3_stem_and_preserves_image_xml_md5()
    -> Result<(), Box<dyn std::error::Error>> {
        let xml_md5 = "11112222333344445555666677778888";
        let packed_stem = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let packed = build_wechat4_packed_info_with_stem(packed_stem);

        let hints = extract_packed_info_hints(&packed);
        assert_eq!(hints.md5.as_deref(), Some(packed_stem));
        assert_eq!(hints.strings, vec![packed_stem.to_owned()]);

        // 全 0 的 32 位十六进制字符串不应被嵌套 varint 误吞为空
        let zero_stem = "00000000000000000000000000000000";
        let zero_packed = build_wechat4_packed_info_with_stem(zero_stem);
        let zero_hints = extract_packed_info_hints(&zero_packed);
        assert_eq!(zero_hints.md5.as_deref(), Some(zero_stem));

        // 含非空白长度字节（如 0x24 = '$'）的嵌套 protobuf 亦能准确递归拆包
        let mut inner_36 = vec![0x0a, 0x24];
        inner_36.extend_from_slice(b"report_2026_11_synthetic_archive.pdf");
        let mut outer_36 = vec![0x1a, u8::try_from(inner_36.len()).unwrap_or(0)];
        outer_36.extend_from_slice(&inner_36);
        let hints_36 = extract_packed_info_hints(&outer_36);
        assert_eq!(
            hints_36.file_name.as_deref(),
            Some("report_2026_11_synthetic_archive.pdf")
        );

        // parse_image_xml 保留 XML md5 且同时填充 local_file_stem
        let img_xml = format!(
            r#"<msg><img md5="{xml_md5}" aeskey="synthetic_aes" length="8192" hdlength="1024" /></msg>"#
        );
        let decoded = parse_message_payload(3, img_xml.as_bytes(), 0, Some(&packed), false);
        assert_eq!(decoded.kind, MessageKind::Image);
        assert_eq!(
            decoded.content,
            ParsedContent::Image {
                md5: Some(xml_md5.to_owned()),
                aes_key: Some("synthetic_aes".to_owned()),
                length: Some(8192),
                thumb_length: Some(1024),
                local_file_stem: Some(packed_stem.to_owned()),
            }
        );

        // 旧版 JSON 反序列化向后兼容（缺失 local_file_stem 时默认为 None）
        let legacy_json =
            r#"{"Image":{"md5":"11112222333344445555666677778888","aes_key":null,"length":100,"thumb_length":50}}"#;
        let parsed_legacy: ParsedContent = serde_json::from_str(legacy_json)?;
        assert!(matches!(
            parsed_legacy,
            ParsedContent::Image {
                local_file_stem: None,
                ..
            }
        ));

        Ok(())
    }

    #[test]
    fn quote_summarizes_media_appmsg_and_strips_raw_xml_and_aeskey() {
        let assert_clean_quote = |decoded: &DecodedMessagePayload, expected_quoted: &str| {
            assert_eq!(decoded.kind, MessageKind::Quote);
            let lower_text = decoded.text.to_ascii_lowercase();
            assert!(!lower_text.contains("aeskey"), "text 泄漏 aeskey: {}", decoded.text);
            assert!(!lower_text.contains("<?xml"), "text 泄漏 <?xml: {}", decoded.text);
            assert!(!lower_text.contains("<msg"), "text 泄漏 <msg: {}", decoded.text);
            if let ParsedContent::Quote { quoted_content, .. } = &decoded.content {
                assert_eq!(quoted_content, expected_quoted);
                let lower_q = quoted_content.to_ascii_lowercase();
                assert!(!lower_q.contains("aeskey"));
                assert!(!lower_q.contains("<?xml"));
                assert!(!lower_q.contains("<msg"));
            } else {
                panic!("expected ParsedContent::Quote");
            }
        };

        // 1. 引用图片（含 <?xml、aeskey、cdnthumbaeskey 与群聊前缀）
        let quote_img = r"<msg><appmsg><type>57</type><title>这张很清晰</title><refermsg><type>3</type><svrid>101</svrid><displayname>Alice</displayname><content>wxid_synthetic_alice:
&lt;?xml version=&quot;1.0&quot;?&gt;&lt;msg&gt;&lt;img aeskey=&quot;SECRET_IMG_KEY&quot; cdnthumbaeskey=&quot;SECRET_THUMB_KEY&quot; md5=&quot;1111&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_img.as_bytes(), 0, None, false),
            "[图片]",
        );

        // 2. 引用语音（含 voicelength -> 秒数 & 缺失 -> [语音]）
        let quote_voice = r"<msg><appmsg><type>57</type><title>听完了</title><refermsg><type>34</type><displayname>Bob</displayname><content>&lt;msg&gt;&lt;voicemsg voicelength=&quot;3000&quot; voiceformat=&quot;4&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_voice.as_bytes(), 0, None, false),
            "[语音 3s]",
        );
        let quote_voice_no_len = r"<msg><appmsg><type>57</type><title>听完了</title><refermsg><type>34</type><displayname>Bob</displayname><content>&lt;msg&gt;&lt;voicemsg voiceformat=&quot;4&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_voice_no_len.as_bytes(), 0, None, false),
            "[语音]",
        );

        // 3. 引用视频、表情、位置
        let quote_video = r"<msg><appmsg><type>57</type><title>好看</title><refermsg><type>43</type><displayname>Alice</displayname><content>&lt;msg&gt;&lt;videomsg aeskey=&quot;SECRET_VID&quot; playlength=&quot;9&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_video.as_bytes(), 0, None, false),
            "[视频]",
        );
        let quote_emoji = r"<msg><appmsg><type>57</type><title>哈哈</title><refermsg><type>47</type><displayname>Alice</displayname><content>&lt;msg&gt;&lt;emoji aeskey=&quot;SECRET_EMOJI&quot; md5=&quot;eeee&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_emoji.as_bytes(), 0, None, false),
            "[表情]",
        );
        let quote_loc = r"<msg><appmsg><type>57</type><title>在这汇合</title><refermsg><type>48</type><displayname>Alice</displayname><content>&lt;msg&gt;&lt;location poiname=&quot;人民广场&quot; label=&quot;上海市黄浦区&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_loc.as_bytes(), 0, None, false),
            "[位置] 人民广场",
        );

        // 4. 引用 appmsg（文件/链接/嵌套引用，单层禁止无限递归）
        let quote_file = r"<msg><appmsg><type>57</type><title>已下载</title><refermsg><type>49</type><displayname>Alice</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;6&lt;/type&gt;&lt;title&gt;方案.pdf&lt;/title&gt;&lt;appattach&gt;&lt;aeskey&gt;SECRET_FILE_KEY&lt;/aeskey&gt;&lt;/appattach&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_file.as_bytes(), 0, None, false),
            "[文件] 方案.pdf",
        );
        let quote_link = r"<msg><appmsg><type>57</type><title>好文章</title><refermsg><type>49</type><displayname>Alice</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;5&lt;/type&gt;&lt;title&gt;离线归档设计&lt;/title&gt;&lt;url&gt;https://example.invalid/a&lt;/url&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_link.as_bytes(), 0, None, false),
            "[链接] 离线归档设计",
        );
        let quote_nested = r"<msg><appmsg><type>57</type><title>再回复一层</title><refermsg><type>49</type><displayname>Bob</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;57&lt;/type&gt;&lt;title&gt;第一层回复&lt;/title&gt;&lt;refermsg&gt;&lt;type&gt;3&lt;/type&gt;&lt;content&gt;&amp;lt;msg&amp;gt;&amp;lt;img aeskey=&amp;quot;DEEP_SECRET&amp;quot;/&amp;gt;&amp;lt;/msg&amp;gt;&lt;/content&gt;&lt;/refermsg&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_nested.as_bytes(), 0, None, false),
            "[引用消息] 第一层回复",
        );

        // 5. 未知类型含 XML + aeskey 降级，与纯文本引用保持原样
        let quote_unknown_xml = r"<msg><appmsg><type>57</type><title>看这个</title><refermsg><type>999</type><displayname>Alice</displayname><content>&lt;?xml version=&quot;1.0&quot;?&gt;&lt;msg&gt;&lt;item aeskey=&quot;SECRET_UNK&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_unknown_xml.as_bytes(), 0, None, false),
            "[引用消息]",
        );
        let quote_plain = r"<msg><appmsg><type>57</type><title>收到</title><refermsg><type>1</type><displayname>Alice</displayname><content>明早十点开会</content></refermsg></appmsg></msg>";
        assert_clean_quote(
            &parse_message_payload(49, quote_plain.as_bytes(), 0, None, false),
            "明早十点开会",
        );
    }

    #[test]
    fn emoji_xml_normalizes_case_variants_uses_packed_hints_and_ignores_cdn_urls() {
        let assert_emoji = |decoded: DecodedMessagePayload,
                            expected_md5: Option<&str>,
                            expected_pid: Option<&str>,
                            expected_key: Option<&str>| {
            assert_eq!(decoded.kind, MessageKind::Emoji);
            assert!(
                !decoded.text.contains("http") && !decoded.text.contains("cdnurl"),
                "表情 text 不得包含远端 URL: {}",
                decoded.text
            );
            if let ParsedContent::Emoji {
                md5,
                product_id,
                local_cache_key,
                card,
                ..
            } = decoded.content
            {
                assert_eq!(md5.as_deref(), expected_md5);
                assert_eq!(product_id.as_deref(), expected_pid);
                assert_eq!(local_cache_key.as_deref(), expected_key);
                assert_eq!(card.subtitle.as_deref(), expected_key);
                for (k, v) in &card.details {
                    assert!(
                        !k.contains("url") && !v.contains("http"),
                        "卡片详情不得包含远端 CDN URL: {k}={v}"
                    );
                }
            } else {
                panic!("expected ParsedContent::Emoji");
            }
        };

        // 1. 标准小写 md5 + productid + 忽略 cdnurl/thumburl
        let xml_lower = r#"<msg><emoji md5="AABBCCDDEEFF00112233445566778899" productid="com.synthetic.pack" cdnurl="https://example.invalid/emoji.png" thumburl="https://example.invalid/thumb.png" width="120" height="120" /></msg>"#;
        assert_emoji(
            parse_message_payload(47, xml_lower.as_bytes(), 0, None, false),
            Some("aabbccddeeff00112233445566778899"),
            Some("com.synthetic.pack"),
            Some("emoji/com.synthetic.pack/aabbccddeeff00112233445566778899"),
        );

        // 2. 大写 MD5（含前后空白）+ 无 productid
        let xml_upper = r#"<msg><emoji MD5="  11223344556677889900AABBCCDDEEFF  " externurl="https://example.invalid/ext" /></msg>"#;
        assert_emoji(
            parse_message_payload(47, xml_upper.as_bytes(), 0, None, false),
            Some("11223344556677889900aabbccddeeff"),
            None,
            Some("emoji/custom/11223344556677889900aabbccddeeff"),
        );

        // 3. androidmd5 属性
        let xml_android = r#"<msg><emoji md5="" androidmd5="CAFEBABE00112233445566778899AABB" cdnurl="https://example.invalid/cdn" /></msg>"#;
        assert_emoji(
            parse_message_payload(47, xml_android.as_bytes(), 0, None, false),
            Some("cafebabe00112233445566778899aabb"),
            None,
            Some("emoji/custom/cafebabe00112233445566778899aabb"),
        );

        // 4. XML 缺失有效 md5 时回退 packed_hints.md5_candidates.first()，并验证去重保序
        let first_upper = "DEADBEEF00112233445566778899AABB";
        let first_lower = "deadbeef00112233445566778899aabb";
        let second_lower = "0123456789abcdef0123456789abcdef";
        let mut packed = build_wechat4_packed_info_with_stem(first_upper);
        packed.extend(build_wechat4_packed_info_with_stem(first_lower));
        packed.extend(build_wechat4_packed_info_with_stem(second_lower));
        let hints = extract_packed_info_hints(&packed);
        assert_eq!(hints.md5.as_deref(), Some(first_lower));
        assert_eq!(
            hints.md5_candidates,
            vec![first_lower.to_owned(), second_lower.to_owned()]
        );

        let xml_missing_md5 = r#"<msg><emoji md5="not_a_valid_md5" cdnurl="https://example.invalid/c" /></msg>"#;
        assert_emoji(
            parse_message_payload(47, xml_missing_md5.as_bytes(), 0, Some(&packed), false),
            Some(first_lower),
            None,
            Some(&format!("emoji/custom/{first_lower}")),
        );
    }

    #[test]
    fn deeply_nested_xml_does_not_stack_overflow() {
        let depth = 5_000_usize;
        let mut payload = String::with_capacity(depth * 7 + 32);
        payload.push_str("<msg>");
        for _ in 0..depth {
            payload.push_str("<x>");
        }
        payload.push_str("deep");
        for _ in 0..depth {
            payload.push_str("</x>");
        }
        payload.push_str("</msg>");

        let parsed = parse_message_payload(49, payload.as_bytes(), 0, None, false);
        assert_eq!(parsed.raw_type, 49);
        assert!(matches!(parsed.content, ParsedContent::Unknown { .. }));
    }

    #[test]
    fn merged_forward_extracts_sanitized_submedia_metadata_and_strips_urls_and_keys() {
        let xml = r#"<msg><appmsg><title>群聊记录</title><type>19</type><recorditem><![CDATA[
<recordinfo><datalist>
  <dataitem datatype="2" dataid="rec_img_01">
    <sourcename>Alice</sourcename>
    <sourcetime>10:15</sourcetime>
    <fullmd5>AABBCCDDEEFF00112233445566778899</fullmd5>
    <thumbmd5>11223344556677889900AABBCCDDEEFF</thumbmd5>
    <datasize>4096</datasize>
    <datafmt>jpg</datafmt>
    <cdndataurl>https://example.invalid/img.jpg</cdndataurl>
    <cdndataaeskey>SECRET_AES_KEY</cdndataaeskey>
  </dataitem>
  <dataitem datatype="47" dataid="../bad_id">
    <sourcename>Bob</sourcename>
    <sourcetime>10:16</sourcetime>
    <datatitle>开心</datatitle>
    <emoji md5="DEADBEAF00112233445566778899AABB" cdnurl="https://example.invalid/emoji" />
    <datafmt>gif</datafmt>
  </dataitem>
</datalist></recordinfo>
]]></recorditem></appmsg></msg>"#;
        let parsed = parse_message_payload(49, xml.as_bytes(), 0, None, false);
        let ParsedContent::MergedForward { items, .. } = parsed.content else {
            panic!("expected MergedForward");
        };
        assert_eq!(items.len(), 2);

        let img = &items[0];
        assert_eq!(img.kind, MessageKind::Image);
        assert_eq!(
            img.media_md5.as_deref(),
            Some("aabbccddeeff00112233445566778899")
        );
        assert_eq!(
            img.thumb_md5.as_deref(),
            Some("11223344556677889900aabbccddeeff")
        );
        assert_eq!(img.data_id.as_deref(), Some("rec_img_01"));
        assert_eq!(img.file_size, Some(4096));
        assert_eq!(img.media_ext.as_deref(), Some("jpg"));
        let serialized = serde_json::to_string(img).unwrap_or_default();
        assert!(!serialized.contains("example.invalid"));
        assert!(!serialized.contains("SECRET_AES_KEY"));

        let em = &items[1];
        assert_eq!(em.kind, MessageKind::Emoji);
        assert_eq!(
            em.media_md5.as_deref(),
            Some("deadbeaf00112233445566778899aabb")
        );
        assert_eq!(em.data_id, None, "非法穿越 dataid 必须被清洗丢弃");
        assert_eq!(em.media_ext.as_deref(), Some("gif"));
    }

    fn encode_pb_varint(mut val: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = u8::try_from(val & 0x7F).unwrap_or(0);
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn build_voice_packed_info(outer_field: u64, sub_field: u64, text: &str) -> Vec<u8> {
        let mut inner = Vec::new();
        // field 1 = varint 1
        encode_pb_varint(1 << 3, &mut inner);
        encode_pb_varint(1, &mut inner);
        // sub_field = UTF-8 bytes
        encode_pb_varint((sub_field << 3) | 2, &mut inner);
        encode_pb_varint(u64::try_from(text.len()).unwrap_or(0), &mut inner);
        inner.extend_from_slice(text.as_bytes());

        let mut outer = Vec::new();
        encode_pb_varint(1 << 3, &mut outer);
        encode_pb_varint(2, &mut outer);
        encode_pb_varint((outer_field << 3) | 2, &mut outer);
        encode_pb_varint(u64::try_from(inner.len()).unwrap_or(0), &mut outer);
        outer.extend_from_slice(&inner);
        outer
    }

    #[test]
    fn voice_transcript_extracts_from_packed_info_and_xml_and_rejects_noise() {
        let voice_xml = r#"<msg><voicemsg voicelength="3200" voiceformat="4" clientmsgid="v_01" /></msg>"#;

        // 1. 标准微信 4.x field 5 -> field 2（含 CRLF 归一化）
        let pb_5_2 = build_voice_packed_info(5, 2, "  第一行转文字\r\n第二行 ChatFolio  ");
        let parsed = parse_message_payload(34, voice_xml.as_bytes(), 0, Some(&pb_5_2), false);
        assert_eq!(parsed.kind, MessageKind::Voice);
        assert!(parsed.text.contains("[语音 4s] 第一行转文字"));
        assert_eq!(
            parsed.content,
            ParsedContent::Voice {
                length_ms: Some(3200),
                voice_format: Some(4),
                client_msg_id: Some("v_01".to_owned()),
                transcript: Some("第一行转文字\n第二行 ChatFolio".to_owned()),
            }
        );

        // 2. Zstd 压缩 packed_info_data 与兼容 field 14 -> field 2
        let pb_14_2 = build_voice_packed_info(14, 2, "兼容字段14转文字");
        let compressed = zstd::bulk::compress(&pb_14_2, 3).unwrap_or_default();
        let parsed_zstd =
            parse_message_payload(34, voice_xml.as_bytes(), 0, Some(&compressed), false);
        assert!(matches!(
            parsed_zstd.content,
            ParsedContent::Voice {
                transcript: Some(ref t),
                ..
            } if t == "兼容字段14转文字"
        ));

        // 3. XML <voicetrans> 兜底
        let xml_trans = r#"<msg><voicemsg voicelength="1800" voiceformat="4" /><voicetrans transtext="XML 兜底语音转写" /></msg>"#;
        let parsed_xml = parse_message_payload(34, xml_trans.as_bytes(), 0, None, false);
        assert!(matches!(
            parsed_xml.content,
            ParsedContent::Voice {
                transcript: Some(ref t),
                ..
            } if t == "XML 兜底语音转写"
        ));

        // 4. 图片 field 3、敏感字段、纯 MD5 与截断畸形字节不得产生误提取
        let img_pb = build_wechat4_packed_info_with_stem("aabbccddeeff00112233445566778899");
        assert_eq!(extract_voice_transcript_from_packed_info(&img_pb), None);

        let leak_pb = build_voice_packed_info(5, 2, "aeskey=SECRET_TOKEN_SHOULD_NOT_SHOW");
        assert_eq!(extract_voice_transcript_from_packed_info(&leak_pb), None);

        let md5_pb = build_voice_packed_info(5, 2, "AABBCCDDEEFF00112233445566778899");
        assert_eq!(extract_voice_transcript_from_packed_info(&md5_pb), None);

        let truncated = &pb_5_2[..pb_5_2.len() - 3];
        assert_eq!(extract_voice_transcript_from_packed_info(truncated), None);
    }
}
