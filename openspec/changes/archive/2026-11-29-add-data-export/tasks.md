# 任务清单：add-data-export

## 1. OpenSpec 规范校验与文档索引

- [x] 1.1 起草 `openspec/changes/add-data-export/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与 `specs/exporter/spec.md`（仅含 `## ADDED Requirements`、无 `## Purpose`），运行 `npx --yes @fission-ai/openspec validate add-data-export --strict --no-interactive` 确认 0 错误
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `add-data-export` 状态与能力说明，并通过全量 OpenSpec 严格校验

## 2. `crates/core-export` Markdown 与增量游标 JSON 引擎

- [x] 2.1 在 `crates/core-export/src/{model.rs,lib.rs}` 补充 `MarkdownExportRequest`/`MarkdownExportReport`、`JsonExportRequest`/`JsonExportReport`、`ExportCursorFile`/`SessionExportWatermark` 公开模型与函数重导出，保持既有 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 向后兼容
- [x] 2.2 实现 `crates/core-export/src/markdown.rs`（`export_accounts_markdown`）：生成 `<out>/README.md` 与 `<out>/accounts/<safe_acc>/<safe_session>.md`，按 `YYYY-MM-DD` 分组排版全 16 种 `MessageKind`、`MergedForward` 缩进列表展开、严格 Markdown 转义与 `aes_key`/XML 敏感字段剥离；复用 `ExportAssetStore` 与 `MediaExportOptions` 生成相对路径引用（`../../assets/...`）并诚实记录缺失/降级原因；执行路径重叠校验、协作取消、进度回调与单元测试
- [x] 2.3 实现 `crates/core-export/src/json_export.rs`（`export_accounts_json`）：生成 `<out>/manifest.json`、`<out>/accounts/<safe_acc>/<safe_session>.json` 与原子落盘的 `ExportCursorFile`（`<out>/cursor.json` 或指定 `cursor_out_path`）；实现基于 `(timestamp, local_id, shard)` 的两轮增量游标判定、0 新增水位保真、敏感字段剥离、媒体开关与去重、路径校验与协作取消，并补充同秒多消息两轮续导单测通过 `cargo test -p memotrace-core-export`

## 3. `crates/cli` 命令行导出与端到端演示

- [x] 3.1 扩展 `crates/cli/src/cmd_export.rs`：实现 `memotrace-cli export markdown ...`、`memotrace-cli export json [--cursor <file>] [--cursor-out <file>] ...` 与 `memotrace-cli export demo`（基于 `wxid_synthetic_*` 合成账号端到端验证 HTML + Markdown + 两轮增量游标 JSON）
- [x] 3.2 在 `crates/cli` 补充 `markdown`、`json` 游标续导、`demo` 与路径重叠拒绝单元测试，通过 `cargo test -p memotrace-cli`

## 4. `src-tauri/` 桌面导出 IPC 命令与安全校验

- [x] 4.1 在 `src-tauri/src/export.rs` 实现 `RunMarkdownExportInput`/`MarkdownExportReportDto` 与 `RunJsonExportInput`/`JsonExportReportDto`，复用 `ExportState` 排他运行、`ViewerState::acquire_read_guard` 读守卫保护、`"export:progress"` 推送、单账号密钥立即 `drop` 擦除以及输出目录与游标路径安全校验
- [x] 4.2 在 `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs` 注册 `run_markdown_export` 与 `run_json_export` 两个 `spawn_blocking` 命令，并补充桌面导出单元测试（覆盖路径重叠拦截、游标不存在报错、两轮续导水位保持与互斥调度），通过 `cargo test -p memotrace-app`

## 5. `src/` 前端双 Tab 激活与合成演示更新

- [x] 5.1 扩展 `src/lib/tauri.ts` 与 `src/lib/syntheticExportDemo.ts`，补充 `runMarkdownExport` / `runJsonExport` 类型与命令绑定，以及 `!isDesktopHost()` 下仅含 `wxid_synthetic_*` 账号的 Markdown 与两轮增量游标 JSON 演示实现
- [x] 5.2 更新 `src/components/export/ExportWorkspace.tsx` 正式激活「Markdown 归档」与「增量游标 JSON」两个 Tab（移除锁定占位），在 JSON Tab 实现上次 `cursor.json` 路径输入/目录辅助选择、起始时间戳 `since` 输入及完成后 `next_since` 与游标文件路径展示

## 6. 本地门禁校验与真机人工验收

- [x] 6.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [ ] 6.2 在 Windows 桌面窗口实测 Markdown 归档导出与两轮增量游标 JSON 续导（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 6 节检查（真机未实测项按项目留痕规范如实保留未勾选状态）后，执行 `npx --yes @fission-ai/openspec archive add-data-export` 归档并合入主规范。
