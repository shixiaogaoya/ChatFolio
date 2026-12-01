//! 纯安全 Rust OOXML（`ZIP32` + `XML 1.0` 清洗）最小打包构建器，零 `unsafe`、零外部进程或网络依赖。

use std::collections::HashSet;
use std::io::Write as _;

use crc32fast::Hasher as Crc32Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;

use crate::error::ExportError;

const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_VERSION_NEEDED: u16 = 20;
const ZIP_VERSION_MADE_BY: u16 = 20;
const ZIP_FLAG_UTF8: u16 = 0x0800;
const ZIP_METHOD_STORED: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;
const ZIP_DOS_DEFAULT_TIME: u16 = 0;
const ZIP_DOS_DEFAULT_DATE: u16 = 0x5421; // 2022-01-01

struct ZipEntryRecord {
    name_bytes: Vec<u8>,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

/// 纯安全 `ZIP32` 归档构建器，用于构建 `.xlsx` 与 `.docx` 等 OOXML 文件。
pub(crate) struct OoxmlZipBuilder {
    archive_bytes: Vec<u8>,
    entries: Vec<ZipEntryRecord>,
    seen_names: HashSet<String>,
}

impl OoxmlZipBuilder {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            archive_bytes: Vec::with_capacity(16 * 1024),
            entries: Vec::new(),
            seen_names: HashSet::new(),
        }
    }

    pub(crate) fn add_file(&mut self, name: &str, data: &[u8]) -> Result<(), ExportError> {
        let normalized = name.trim_start_matches('/').replace('\\', "/");
        if normalized.is_empty() || normalized.contains("..") {
            return Err(ExportError::InvalidArgument(format!(
                "OOXML 归档内部路径非法: {name}"
            )));
        }
        if !self.seen_names.insert(normalized.clone()) {
            return Err(ExportError::InvalidArgument(format!(
                "OOXML 归档内部路径重复: {normalized}"
            )));
        }

        let name_bytes = normalized.into_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 归档文件名过长，超出 ZIP32 上限".to_owned())
        })?;

        let mut hasher = Crc32Hasher::new();
        hasher.update(data);
        let crc32 = hasher.finalize();

        let uncompressed_size = u32::try_from(data.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 单文件体积超出 ZIP32 4 GiB 上限".to_owned())
        })?;

        let (method, payload): (u16, Vec<u8>) = compress_or_store(data);
        let compressed_size = u32::try_from(payload.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 压缩后体积超出 ZIP32 4 GiB 上限".to_owned())
        })?;

        let local_header_offset = u32::try_from(self.archive_bytes.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 归档总偏移超出 ZIP32 4 GiB 上限".to_owned())
        })?;

        write_local_file_header(
            &mut self.archive_bytes,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            name_len,
            &name_bytes,
        );
        self.archive_bytes.extend_from_slice(&payload);

        self.entries.push(ZipEntryRecord {
            name_bytes,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Vec<u8>, ExportError> {
        let cd_offset = u32::try_from(self.archive_bytes.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 中央目录偏移超出 ZIP32 4 GiB 上限".to_owned())
        })?;

        for entry in &self.entries {
            write_central_dir_header(&mut self.archive_bytes, entry)?;
        }

        let cd_size = u32::try_from(self.archive_bytes.len() - cd_offset as usize).map_err(|_| {
            ExportError::InvalidArgument("OOXML 中央目录体积超出 ZIP32 上限".to_owned())
        })?;
        let entry_count = u16::try_from(self.entries.len()).map_err(|_| {
            ExportError::InvalidArgument("OOXML 条目数量超出 ZIP32 65535 上限".to_owned())
        })?;

        write_eocd(&mut self.archive_bytes, entry_count, cd_size, cd_offset);
        Ok(self.archive_bytes)
    }
}

fn compress_or_store(data: &[u8]) -> (u16, Vec<u8>) {
    if data.len() < 32 {
        return (ZIP_METHOD_STORED, data.to_vec());
    }
    let mut encoder = DeflateEncoder::new(Vec::with_capacity(data.len() / 2), Compression::default());
    if encoder.write_all(data).is_ok()
        && let Ok(compressed) = encoder.finish()
        && compressed.len() < data.len()
    {
        return (ZIP_METHOD_DEFLATE, compressed);
    }
    (ZIP_METHOD_STORED, data.to_vec())
}

fn write_local_file_header(
    out: &mut Vec<u8>,
    method: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    name_len: u16,
    name_bytes: &[u8],
) {
    out.extend_from_slice(&ZIP_LOCAL_FILE_HEADER_SIG.to_le_bytes());
    out.extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
    out.extend_from_slice(&ZIP_FLAG_UTF8.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&ZIP_DOS_DEFAULT_TIME.to_le_bytes());
    out.extend_from_slice(&ZIP_DOS_DEFAULT_DATE.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_size.to_le_bytes());
    out.extend_from_slice(&uncomp_size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
}

fn write_central_dir_header(out: &mut Vec<u8>, entry: &ZipEntryRecord) -> Result<(), ExportError> {
    let name_len = u16::try_from(entry.name_bytes.len()).map_err(|_| {
        ExportError::InvalidArgument("OOXML 文件名过长".to_owned())
    })?;
    out.extend_from_slice(&ZIP_CENTRAL_DIR_HEADER_SIG.to_le_bytes());
    out.extend_from_slice(&ZIP_VERSION_MADE_BY.to_le_bytes());
    out.extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
    out.extend_from_slice(&ZIP_FLAG_UTF8.to_le_bytes());
    out.extend_from_slice(&entry.method.to_le_bytes());
    out.extend_from_slice(&ZIP_DOS_DEFAULT_TIME.to_le_bytes());
    out.extend_from_slice(&ZIP_DOS_DEFAULT_DATE.to_le_bytes());
    out.extend_from_slice(&entry.crc32.to_le_bytes());
    out.extend_from_slice(&entry.compressed_size.to_le_bytes());
    out.extend_from_slice(&entry.uncompressed_size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
    out.extend_from_slice(&0_u16.to_le_bytes()); // comment len
    out.extend_from_slice(&0_u16.to_le_bytes()); // disk number start
    out.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
    out.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
    out.extend_from_slice(&entry.local_header_offset.to_le_bytes());
    out.extend_from_slice(&entry.name_bytes);
    Ok(())
}

fn write_eocd(out: &mut Vec<u8>, entry_count: u16, cd_size: u32, cd_offset: u32) {
    out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0_u16.to_le_bytes()); // start disk
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // comment length
}

/// 过滤非法 XML 1.0 控制字符并转义 `& < > " '`，保障生成的 `.xlsx` / `.docx` 可被严格 XML 解析器正常打开。
#[must_use]
pub fn xml_escape_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        let valid_xml10 = ch == '\t'
            || ch == '\n'
            || ch == '\r'
            || (ch >= '\u{20}' && ch != '\u{7F}' && ch != '\u{FFFE}' && ch != '\u{FFFF}');
        if !valid_xml10 {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use flate2::read::DeflateDecoder;

    use super::*;

    #[test]
    fn zip_builder_roundtrips_deflate_and_stored_entries_with_valid_crc() {
        let mut builder = OoxmlZipBuilder::new();
        let repeated = "ChatFolio OOXML 压缩测试数据！\n".repeat(20);
        builder
            .add_file("tiny.txt", b"ok")
            .unwrap_or_else(|e| panic!("add tiny failed: {e}"));
        builder
            .add_file("xl/workbook.xml", repeated.as_bytes())
            .unwrap_or_else(|e| panic!("add workbook failed: {e}"));

        let zip_bytes = builder.finish().unwrap_or_else(|e| panic!("finish zip failed: {e}"));
        assert!(zip_bytes.starts_with(b"PK\x03\x04"));

        // 解析第 1 与第 2 个 Local File Header 验证内容往返一致
        let mut pos = 0_usize;
        let mut decoded_files = Vec::new();
        while pos + 4 <= zip_bytes.len() && &zip_bytes[pos..pos + 4] == b"PK\x03\x04" {
            let method = u16::from_le_bytes([zip_bytes[pos + 8], zip_bytes[pos + 9]]);
            let expected_crc = u32::from_le_bytes([
                zip_bytes[pos + 14],
                zip_bytes[pos + 15],
                zip_bytes[pos + 16],
                zip_bytes[pos + 17],
            ]);
            let comp_len = usize::try_from(u32::from_le_bytes([
                zip_bytes[pos + 18],
                zip_bytes[pos + 19],
                zip_bytes[pos + 20],
                zip_bytes[pos + 21],
            ]))
            .unwrap_or(0);
            let name_len = usize::from(u16::from_le_bytes([
                zip_bytes[pos + 26],
                zip_bytes[pos + 27],
            ]));
            let extra_len = usize::from(u16::from_le_bytes([
                zip_bytes[pos + 28],
                zip_bytes[pos + 29],
            ]));
            let name_start = pos + 30;
            let data_start = name_start + name_len + extra_len;
            let name = String::from_utf8_lossy(&zip_bytes[name_start..name_start + name_len]).into_owned();
            let comp_slice = &zip_bytes[data_start..data_start + comp_len];
            let plain = if method == ZIP_METHOD_DEFLATE {
                let mut dec = DeflateDecoder::new(comp_slice);
                let mut buf = Vec::new();
                dec.read_to_end(&mut buf)
                    .unwrap_or_else(|e| panic!("inflate failed: {e}"));
                buf
            } else {
                comp_slice.to_vec()
            };
            let mut hasher = Crc32Hasher::new();
            hasher.update(&plain);
            assert_eq!(hasher.finalize(), expected_crc);
            decoded_files.push((name, plain));
            pos = data_start + comp_len;
        }

        assert_eq!(decoded_files.len(), 2);
        assert_eq!(decoded_files[0].0, "tiny.txt");
        assert_eq!(decoded_files[0].1, b"ok");
        assert_eq!(decoded_files[1].0, "xl/workbook.xml");
        assert_eq!(decoded_files[1].1, repeated.as_bytes());
    }

    #[test]
    fn xml_escape_text_strips_invalid_control_chars_and_escapes_entities() {
        let dirty = "a&b<c>\"'\x00\x0B\x1F\x7F\u{FFFE}\n\tok";
        let clean = xml_escape_text(dirty);
        assert_eq!(clean, "a&amp;b&lt;c&gt;&quot;&apos;\n\tok");
    }
}
