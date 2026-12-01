# 任务清单：`add-office-export`

## 1. 纯安全 OOXML ZIP 打包与核心办公导出引擎（`core-export`）
- [x] 在 `crates/core-export/Cargo.toml` 引入既有锁定的 `crc32fast` 与 `flate2`，新建 `ooxml_zip.rs` 实现标准 ZIP32 打包、XML 1.0 字符清洗与往返校验单测
- [x] 在 `crates/core-export/src/{model.rs, office.rs, lib.rs}` 实现 `OfficeExportFormat`（`Csv`/`Xlsx`/`Docx`/`Txt`/`Contacts`）、`OfficeExportRequest`、`OfficeExportReport` 与 `export_accounts_office`，覆盖公式注入中和、16 种消息排版及联系人名录汇总
- [x] 新增 `crates/core-export/tests/office_export_tests.rs` 端到端测试 5 种格式产物校验、敏感字段剥离、目录重叠拦截与协作取消

## 2. CLI 办公导出子命令（`cli`）
- [x] 扩展 `crates/cli/src/cmd_export.rs` 新增 `csv`、`xlsx`、`docx`、`txt`、`contacts` 子命令并在 `crates/cli/tests/cli_e2e.rs` 补充端到端验证

## 3. 桌面宿主 IPC 与前端工作台（`src-tauri` & `src/`）
- [x] 在 `src-tauri/src/{export.rs, commands.rs, lib.rs}` 实现并注册 `run_office_export`，复用 `ExportState` 与 `ViewerState` 读守卫并补充集成测试
- [x] 更新 `src/lib/tauri.ts`、`src/lib/syntheticExportDemo.ts` 与 `src/components/export/ExportWorkspace.tsx`，接入 5 个办公导出 Tab 与合成预览

## 4. 全量验收与归档
- [x] 运行 OpenSpec 严格校验、红线审计、`scripts/ci` Python 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用 Excel / WPS / Word / 记事本实际打开导出的 CSV、XLSX、DOCX、TXT 与联系人名录文件核验中文编码与版式兼容性
