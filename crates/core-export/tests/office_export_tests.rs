//! `add-office-export` 集成测试：验证 CSV / XLSX / DOCX / TXT / 联系人名录、公式中和、OOXML 校验、脱敏及路径边界。

use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{AccountBinding, AccountDb};
use chatfolio_core_export::{
    ExportAccountSource, ExportError, MediaExportOptions, OfficeExportFormat, OfficeExportRequest,
    export_accounts_office, sanitize_csv_cell,
};
use chatfolio_core_media::AccountMediaCache;
use flate2::read::DeflateDecoder;
use rusqlite::Connection;
use tempfile::TempDir;

fn read_zip_entries(zip_bytes: &[u8]) -> HashMap<String, Vec<u8>> {
    assert!(zip_bytes.starts_with(b"PK\x03\x04"), "不是合法 ZIP 归档");
    let mut map = HashMap::new();
    let mut pos = 0_usize;
    while pos + 30 <= zip_bytes.len() && &zip_bytes[pos..pos + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes([zip_bytes[pos + 8], zip_bytes[pos + 9]]);
        let comp_len = usize::try_from(u32::from_le_bytes([
            zip_bytes[pos + 18],
            zip_bytes[pos + 19],
            zip_bytes[pos + 20],
            zip_bytes[pos + 21],
        ]))
        .unwrap_or(0);
        let name_len = usize::from(u16::from_le_bytes([zip_bytes[pos + 26], zip_bytes[pos + 27]]));
        let extra_len = usize::from(u16::from_le_bytes([zip_bytes[pos + 28], zip_bytes[pos + 29]]));
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let name = String::from_utf8_lossy(&zip_bytes[name_start..name_start + name_len]).into_owned();
        let comp_slice = &zip_bytes[data_start..data_start + comp_len];
        let plain = if method == 8 {
            let mut dec = DeflateDecoder::new(comp_slice);
            let mut buf = Vec::new();
            dec.read_to_end(&mut buf)
                .unwrap_or_else(|e| panic!("zip entry {name} inflate 失败: {e}"));
            buf
        } else {
            comp_slice.to_vec()
        };
        map.insert(name, plain);
        pos = data_start + comp_len;
    }
    map
}

fn open_synth_export_source(root: &Path, inject_edge_cases: bool) -> (ExportAccountSource, TempDir) {
    let temp = TempDir::new().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let synth_root = temp.path().join("seed");
    let synth = generate_synthetic_account(&synth_root)
        .unwrap_or_else(|e| panic!("generate_synthetic_account failed: {e}"));

    if inject_edge_cases {
        let contact_db = synth.decrypted_db_dir.join("contact.db");
        let conn = Connection::open(&contact_db).unwrap_or_else(|e| panic!("open contact failed: {e}"));
        conn.execute(
            "INSERT INTO contact(username, alias, nick_name, remark, head_img_md5) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "wxid_synthetic_formula",
                "formula_alias",
                "=CMD|'/C calc'!A0\x00\x0B",
                "@SUM(1+1)*cmd",
                "0123456789abcdef0123456789abcdef",
            ],
        )
        .unwrap_or_else(|e| panic!("insert formula contact failed: {e}"));

        let msg_db = synth.decrypted_db_dir.join("message_0.db");
        let mconn = Connection::open(&msg_db).unwrap_or_else(|e| panic!("open msg db failed: {e}"));
        let mut stmt = mconn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'msg_%'")
            .unwrap_or_else(|e| panic!("prepare msg table query failed: {e}"));
        let msg_tables: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap_or_else(|e| panic!("query msg tables failed: {e}"))
            .filter_map(Result::ok)
            .collect();
        drop(stmt);
        for table_name in msg_tables {
            let sql = format!(
                "INSERT INTO \"{table_name}\"(local_id, server_id, local_type, real_sender_id, create_time, message_content) VALUES (?1, ?2, 1, 1, 1764320500, ?3)"
            );
            mconn
                .execute(
                    &sql,
                    rusqlite::params![
                        99_001_i64,
                        99_001_i64,
                        "=HYPERLINK(\"http://evil.invalid\",\"点击\")\x00\x0B 测试控制字符清洗"
                    ],
                )
                .unwrap_or_else(|e| panic!("insert formula msg into {table_name} failed: {e}"));
        }
    }

    let binding = AccountBinding {
        account_id: synth.account_id.clone(),
        wxid: "wxid_synthetic_self".to_owned(),
        display_name: "我(合成账号)".to_owned(),
        source_account_dir: None,
        decrypted_db_dir: synth.decrypted_db_dir.clone(),
    };
    let db = AccountDb::open(binding).unwrap_or_else(|e| panic!("open AccountDb failed: {e}"));
    let media_cache = AccountMediaCache::open(synth_root.join("workspace"), &synth.account_id)
        .unwrap_or_else(|e| panic!("open cache failed: {e}"));

    let _ = root;
    let src = ExportAccountSource {
        account_id: synth.account_id,
        wxid: "wxid_synthetic_self".to_owned(),
        display_name: "我(合成账号)".to_owned(),
        db,
        media_cache,
        source_account_dir: None,
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    };
    (src, temp)
}

#[test]
fn sanitize_csv_cell_neutralizes_all_formula_prefixes() {
    assert_eq!(sanitize_csv_cell("=1+1"), "'=1+1");
    assert_eq!(sanitize_csv_cell("+cmd"), "'+cmd");
    assert_eq!(sanitize_csv_cell("-2+3"), "'-2+3");
    assert_eq!(sanitize_csv_cell("@SUM(A1)"), "'@SUM(A1)");
    assert_eq!(sanitize_csv_cell("\twhoami"), "'\twhoami");
    assert_eq!(sanitize_csv_cell("\rcalc"), "'\rcalc");
    assert_eq!(sanitize_csv_cell("普通中文消息"), "普通中文消息");
}

fn find_first_session_file(accounts_dir: &Path, ext: &str) -> std::path::PathBuf {
    for acc_entry in fs::read_dir(accounts_dir)
        .unwrap_or_else(|e| panic!("read accounts dir {} failed: {e}", accounts_dir.display()))
    {
        let acc_path = acc_entry.unwrap_or_else(|e| panic!("dir entry err: {e}")).path();
        if !acc_path.is_dir() {
            continue;
        }
        let mut candidates = Vec::new();
        for f_entry in fs::read_dir(&acc_path)
            .unwrap_or_else(|e| panic!("read {} failed: {e}", acc_path.display()))
        {
            let fp = f_entry.unwrap_or_else(|e| panic!("file entry err: {e}")).path();
            if fp.extension().and_then(|s| s.to_str()) == Some(ext) {
                candidates.push(fp);
            }
        }
        candidates.sort();
        if let Some(found) = candidates.into_iter().next() {
            return found;
        }
    }
    panic!("no *.{ext} file found under {}", accounts_dir.display());
}

#[test]
fn office_export_generates_valid_csv_xlsx_docx_txt_and_contacts() {
    let out_root = TempDir::new().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let (src, _seed_guard) = open_synth_export_source(out_root.path(), true);

    // 1. CSV
    let csv_out = out_root.path().join("csv_out");
    let csv_rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Csv,
            accounts: vec![src.clone()],
            output_dir: csv_out.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("csv export failed: {e}"));
    assert!(csv_rep.total_messages > 0);
    let index_csv = fs::read(&csv_rep.index_path).unwrap_or_else(|e| panic!("read index.csv: {e}"));
    assert!(index_csv.starts_with(b"\xEF\xBB\xBF"), "CSV 必须以 UTF-8 BOM 开头");
    let alice_csv_path = find_first_session_file(&csv_out.join("accounts"), "csv");
    let alice_csv = fs::read_to_string(&alice_csv_path)
        .unwrap_or_else(|e| panic!("read session csv failed: {e}"));
    assert!(alice_csv.contains("'=HYPERLINK"), "CSV 必须中和公式注入: {alice_csv}");
    assert!(!alice_csv.contains("aes_key"), "CSV 严禁泄露 aes_key");

    // 2. XLSX
    let xlsx_out = out_root.path().join("xlsx_out");
    let xlsx_rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Xlsx,
            accounts: vec![src.clone()],
            output_dir: xlsx_out.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("xlsx export failed: {e}"));
    let xlsx_session_path = find_first_session_file(&xlsx_out.join("accounts"), "xlsx");
    let xlsx_zip = read_zip_entries(
        &fs::read(&xlsx_session_path).unwrap_or_else(|e| panic!("read xlsx failed: {e}")),
    );
    assert!(xlsx_zip.contains_key("[Content_Types].xml"));
    assert!(xlsx_zip.contains_key("_rels/.rels"));
    assert!(xlsx_zip.contains_key("xl/workbook.xml"));
    assert!(xlsx_zip.contains_key("xl/_rels/workbook.xml.rels"));
    assert!(xlsx_zip.contains_key("xl/styles.xml"));
    let styles_xml = String::from_utf8_lossy(
        xlsx_zip
            .get("xl/styles.xml")
            .unwrap_or_else(|| panic!("missing xl/styles.xml")),
    );
    assert!(styles_xml.contains("patternType=\"gray125\""));
    assert!(styles_xml.contains("fillId=\"2\""));
    let sheet_xml = String::from_utf8_lossy(
        xlsx_zip
            .get("xl/worksheets/sheet1.xml")
            .unwrap_or_else(|| panic!("missing sheet1.xml")),
    );
    assert!(sheet_xml.contains("t=\"inlineStr\""));
    assert!(sheet_xml.contains("测试控制字符清洗"));
    assert!(!sheet_xml.contains('\x00') && !sheet_xml.contains('\x0B'));
    assert!(xlsx_rep.index_path.is_file());

    // 3. DOCX
    assert_docx_and_txt_and_contacts(out_root.path(), src);
}

fn assert_docx_and_txt_and_contacts(root: &Path, src: ExportAccountSource) {
    let docx_out = root.join("docx_out");
    let docx_rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Docx,
            accounts: vec![src.clone()],
            output_dir: docx_out.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("docx export failed: {e}"));
    let docx_session_path = find_first_session_file(&docx_out.join("accounts"), "docx");
    let docx_zip = read_zip_entries(
        &fs::read(&docx_session_path).unwrap_or_else(|e| panic!("read docx failed: {e}")),
    );
    assert!(docx_zip.contains_key("word/styles.xml"));
    let doc_xml = String::from_utf8_lossy(
        docx_zip
            .get("word/document.xml")
            .unwrap_or_else(|| panic!("missing word/document.xml")),
    );
    assert!(doc_xml.contains("测试控制字符清洗"));
    assert!(!doc_xml.contains("aes_key"));
    assert!(docx_rep.index_path.is_file());

    // 4. TXT
    let txt_out = root.join("txt_out");
    let txt_rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Txt,
            accounts: vec![src.clone()],
            output_dir: txt_out.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("txt export failed: {e}"));
    let txt_session_path = find_first_session_file(&txt_out.join("accounts"), "txt");
    let alice_txt = fs::read_to_string(&txt_session_path)
        .unwrap_or_else(|e| panic!("read txt failed: {e}"));
    assert!(alice_txt.contains("=== "));
    assert!(txt_rep.index_path.is_file());

    // 5. Contacts
    let contacts_out = root.join("contacts_out");
    let contacts_rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Contacts,
            accounts: vec![src],
            output_dir: contacts_out.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("contacts export failed: {e}"));
    assert!(contacts_rep.contact_count >= 1);
    let contacts_csv = fs::read_to_string(contacts_out.join("contacts.csv"))
        .unwrap_or_else(|e| panic!("read contacts.csv failed: {e}"));
    assert!(contacts_csv.contains("'=CMD|"), "contacts.csv 必须中和公式注入");
    assert!(contacts_csv.contains("'@SUM("), "contacts.csv 必须中和 @ 开头备注");
    let contacts_xlsx = read_zip_entries(
        &fs::read(&contacts_rep.index_path).unwrap_or_else(|e| panic!("read contacts.xlsx: {e}")),
    );
    assert!(contacts_xlsx.contains_key("xl/worksheets/sheet1.xml"));
}

#[test]
fn office_export_blocks_overlap_and_supports_cancel() {
    let out_root = TempDir::new().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let (src, _seed_guard) = open_synth_export_source(out_root.path(), false);

    let overlap_err = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Csv,
            accounts: vec![src.clone()],
            output_dir: src.workspace_db_dir.join("nested_out"),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        None,
        None,
    )
    .err()
    .unwrap_or_else(|| panic!("overlap output dir must fail"));
    assert!(matches!(overlap_err, ExportError::PathOverlap { .. }));

    let cancel = AtomicBool::new(true);
    let rep = export_accounts_office(
        &OfficeExportRequest {
            format: OfficeExportFormat::Docx,
            accounts: vec![src],
            output_dir: out_root.path().join("cancelled_out"),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::none(),
        },
        Some(&cancel),
        None,
    )
    .unwrap_or_else(|e| panic!("cancelled export should succeed cleanly: {e}"));
    assert!(rep.cancelled);
    assert_eq!(rep.files_written, 0);
}
