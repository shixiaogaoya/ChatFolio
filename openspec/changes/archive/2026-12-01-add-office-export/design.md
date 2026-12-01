# 技术设计：`add-office-export`

## 1. 纯安全 Rust OOXML 打包层（`crates/core-export/src/ooxml_zip.rs`）

- **依赖复用与零联网边界**：仅在 `crates/core-export/Cargo.toml` 声明已在 `Cargo.lock` 锁定的 `flate2 = "1"` 与 `crc32fast = "1"`，严禁引入网络或 `unsafe` 依赖。
- **ZIP32 封装规范**：实现 `OoxmlZipBuilder`，写标准 Local File Header、Central Directory Header 与 EOCD，统一设置通用位标志 `0x0800`（UTF-8 文件名编码）、精确 `CRC-32` 校验；优先使用 Deflate（方法 8），若压缩体积未减小自动回退 Stored（方法 0）。
- **XML 1.0 安全转义（`xml_escape_text`）**：过滤导致 Excel/Word 报文件损坏的非法 XML 1.0 控制字符（仅保留 `\t`、`\n`、`\r` 及 `>= 0x20` 且排除 `0x7F`、`\u{FFFE}`、`\u{FFFF}`），同时转义 `&`、`<`、`>`、`"`、`'`。

## 2. 统一办公导出引擎（`crates/core-export/src/office.rs`）

1. **输入输出模型**：
   - `OfficeExportFormat`：`Csv`、`Xlsx`、`Docx`、`Txt`、`Contacts`（`#[serde(rename_all = "snake_case")]`）。
   - `OfficeExportRequest`：`format`、`accounts`、`output_dir`、`session_ids`、`start_timestamp`、`end_timestamp`、`media`。
   - `OfficeExportReport`：`format`、`output_dir`、`index_path`、`account_count`、`session_count`、`contact_count`、`total_messages`、`files_written`、媒体统计、`cancelled`、`warnings`。
   - 所有写出均复用 `validate_accounts_and_range`、`validate_export_output_dir` 与 `write_bytes_atomic`，复用 `collect_session_messages_filtered` 确保全部记录先经过 `sanitize_rich_message` 剥离 `aes_key` 与 `Quote` 原始 XML。
2. **CSV 导出（`csv`）**：
   - 使用 UTF-8 BOM（`\u{FEFF}`）+ CRLF + RFC 4180 双引号转义，保障 Windows 中文 Excel/WPS 双击无乱码。
   - **OWASP 公式注入防护（`sanitize_csv_cell`）**：文本单元格首字符命中 `=`、`+`、`-`、`@`、`\t`、`\r` 时自动前置单引号 `'`。
   - 产出 `<output_dir>/index.csv` 总览表与 `<output_dir>/accounts/<safe_acc>/<safe_session>.csv` 会话明细表。
3. **XLSX 导出（`xlsx`）**：
   - 产出标准 OOXML 工作簿（`[Content_Types].xml`、`_rels/.rels`、`xl/workbook.xml`、`xl/_rels/workbook.xml.rels`、`xl/styles.xml`、`xl/worksheets/sheet*.xml`），包含加粗表头样式、合理列宽及 `t="inlineStr"` 防公式误执行。
   - 单格截断上限 `32_767` UTF-16/Unicode 安全长度，单表数据超过 `1_000_000` 行自动拆分延续工作表（`消息记录_2` 等），工作表名清洗禁用字符 `[ ] : * ? / \` 并限制 31 字符内。
   - 产出 `<output_dir>/index.xlsx` 总览表与 `<output_dir>/accounts/<safe_acc>/<safe_session>.xlsx` 会话工作簿。
4. **DOCX 导出（`docx`）**：
   - 产出标准 OOXML Word 文档（`[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml`、`word/_rels/document.xml.rels`），按 UTC+8 日期 `YYYY-MM-DD` 输出日期分组小标题、加粗时间戳与发送者行、多行文本自动转为 `<w:br/>` 并覆盖全部 16 种 `MessageKind`（含引用上下文、语音转文字与多层合并转发摘要）。
   - 产出 `<output_dir>/README.txt` 与 `<output_dir>/accounts/<safe_acc>/<safe_session>.docx`。
5. **TXT 纯文本导出（`txt`）**：
   - 产出 `<output_dir>/README.txt` 与 `<output_dir>/accounts/<safe_acc>/<safe_session>.txt`，按 `=== YYYY-MM-DD ===` 分组输出简洁可读对话流与全部 16 种消息摘要。
6. **联系人名录导出（`contacts`）**：
   - 遍历选定账号，汇总 `AccountDb::list_contacts()` 与 `AccountDb::list_sessions()`，按账号输出 `accounts/<safe_acc>/contacts.{csv,xlsx}` 并汇总根目录 `contacts.csv` 与 `contacts.xlsx`（字段含账号、wxid、显示名称、备注、昵称、微信号、类型、折叠状态、头像关联、会话状态与最近消息时间），均经过公式注入防护与 XML 清洗。

## 3. CLI、桌面宿主与前端集成

- `crates/cli` 在 `export` 下增加 `csv`、`xlsx`、`docx`、`txt`、`contacts` 子命令，默认轻量纯文本（支持 `--with-media` 等按需开关）并保留既有全部子命令兼容性。
- `src-tauri` 新增 `run_office_export`（持 `ExportState` 排他运行与 `ViewerState::acquire_read_guard` 只读守卫，推送 `"export:progress"`，单账号结束后立即 `drop` 密钥）。
- `src/components/export/ExportWorkspace.tsx` 新增 5 个格式 Tab 并扩展 `syntheticExportDemo.ts` 提供纯 `wxid_synthetic_*` 合成演示。
