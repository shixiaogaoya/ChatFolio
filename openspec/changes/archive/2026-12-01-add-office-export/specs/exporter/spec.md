## Purpose

规范 `exporter` 能力域的离线办公导出能力（CSV、XLSX、DOCX、TXT 纯文本与联系人名录），确保无需安装本地 Office、零网络外连、防公式注入与合法 OOXML 封装，并打通 CLI、桌面宿主与导出工作台前端。

## ADDED Requirements

### Requirement: Office tabular exports (CSV and XLSX) with formula safety and OOXML compliance
`core-export` MUST 通过 `export_accounts_office` 支持 `Csv` 与 `Xlsx` 两种表格导出格式，复用账号/会话/时间范围筛选、敏感字段剥离（绝不输出 `aes_key` 与 `Quote` 原始 XML）及输出目录重叠校验；CSV 文件 MUST 携带 UTF-8 BOM（`\u{FEFF}`）并使用 `CRLF` 与 RFC 4180 转义，所有文本单元格首字符命中 `= + - @ \t \r` 时 MUST 前置单引号中和公式注入；XLSX 文件 MUST 生成包含 `[Content_Types].xml`、`_rels/.rels`、`xl/workbook.xml`、`xl/_rels/workbook.xml.rels`、`xl/styles.xml` 与 `xl/worksheets/sheet*.xml` 的合法 ZIP32 OOXML 工作簿，过滤非法 XML 1.0 控制字符、使用 `inlineStr` 存储文本并在单表超出百万行或单格超出 32,767 字符时安全分表或截断。

#### Scenario: Export CSV and XLSX with formula neutralization, control-char sanitization, and zero secret leaks
- **WHEN** 导出包含公式注入载荷（如 `=CMD|'/C calc'!A0`）、非法 XML 控制字符、图片 `aes_key`、`Quote` 原始 XML 及全部 16 种消息类型的合成会话至 CSV 与 XLSX
- **THEN** CSV 以 UTF-8 BOM 开头且公式载荷被前缀单引号中和，XLSX 为标准 DEFLATE ZIP32 归档且解压后 XML 部件齐全合法、无控制字符报错，两类产物均不含任何 `aes_key` 或原始 XML 敏感属性

### Requirement: Office document and plaintext exports (DOCX and TXT) covering all 16 message kinds
`core-export` MUST 支持 `Docx` 与 `Txt` 离线归档导出，按东八区（UTC+8）自然日分组输出会话正文并覆盖全部 16 种 `MessageKind`（包含语音转文字、引用回复、链接安全 URL 与嵌套 `MergedForward` 缩进摘要），同样遵守敏感字段剥离、目录重叠拦截与协作式取消；DOCX 文件 MUST 打包为包含 `[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml` 与 `word/_rels/document.xml.rels` 的合法 OOXML Word 文档。

#### Scenario: Export DOCX and TXT archives covering rich messages and cancellation safety
- **WHEN** 对包含多日消息、语音转文字、引用及多层嵌套合并转发的合成会话执行 `Docx` 与 `Txt` 导出，或导出与工作区 `db/` 重叠路径/触发取消令牌
- **THEN** `Docx` 产物解压后 `word/document.xml` 结构完整且无控制字符异常，`Txt` 按 `=== YYYY-MM-DD ===` 分组输出清晰对话流；重叠路径被立即拒绝且取消时安全返回 `cancelled = true`

### Requirement: Offline contact directory export in CSV and XLSX formats
`core-export` MUST 支持 `Contacts` 格式导出离线联系人名录，结合 `AccountDb::list_contacts()` 与 `list_sessions()` 输出账号总表（`contacts.csv`、`contacts.xlsx`）与分账号明细，包含显示名称、备注、昵称、微信号、联系人类型、折叠群标记、头像与会话状态及最近消息时间，并同步应用 CSV 公式注入中和与 XML 1.0 转义。

#### Scenario: Export consolidated contact directory to CSV and XLSX
- **WHEN** 针对包含备注联系人、含公式字符昵称联系人、普通群聊与折叠群聊的账号执行 `Contacts` 导出
- **THEN** 目标目录产出结构完整且经公式中和的 `contacts.csv` 与 `contacts.xlsx`，准确反映联系人分类与会话关联状态且严格保持源库只读

### Requirement: Unified office export CLI, desktop host IPC, and ExportWorkspace integration
`crates/cli` MUST 在 `export` 下提供 `csv`、`xlsx`、`docx`、`txt`、`contacts` 子命令；`src-tauri` MUST 注册受 `ExportState` 防重入与 `ViewerState::acquire_read_guard` 保护的 `run_office_export` 命令并推送 `"export:progress"` 事件；前端 `ExportWorkspace.tsx` MUST 开放上述 5 个导出格式 Tab 并为纯浏览器预览模式提供仅含 `wxid_synthetic_*` 的离线演示实现。

#### Scenario: Run office exports across CLI, Tauri host guard, and ExportWorkspace
- **WHEN** 通过 `chatfolio-cli export <csv|xlsx|docx|txt|contacts>` 或桌面端 `run_office_export`（含写守卫活跃互斥验证）执行办公导出，或在 `ExportWorkspace` 切换 5 个新格式 Tab 触发导出/预览
- **THEN** CLI 与桌面端均正确导出并输出脱敏统计报告（并发读写竞争时被写守卫安全拦截），前端展示清晰进度与结果且在非桌面模式仅使用 `wxid_synthetic_*` 合成样本
