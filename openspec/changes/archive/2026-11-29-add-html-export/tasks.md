# 任务清单：add-html-export

## 1. OpenSpec 规范校验与文档索引

- [x] 1.1 起草 `openspec/changes/add-html-export/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与 `specs/exporter/spec.md`（仅含 `## ADDED Requirements`、无 `## Purpose`），运行 `npx --yes @fission-ai/openspec validate add-html-export --strict --no-interactive` 确认 0 错误
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `add-html-export` 状态与能力说明，并通过全量 OpenSpec 严格校验

## 2. `crates/core-export` 离线分片 HTML 引擎与 `ExportAssetStore`

- [x] 2.1 核对并更新 `crates/core-export/Cargo.toml`（仅引入 Workspace 内既有零网络依赖如 `memotrace-core-crypto`、`memotrace-core-key`、`serde`、`serde_json`、`sha2`、`zeroize` 等），保持 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 向后兼容
- [x] 2.2 实现 `MediaExportOptions`、`ExportAssetStore`（跨账号/跨会话按内容 `SHA-256` 原子去重写入 `<output_dir>/assets/<sha256>.<ext>`）、头像（`head_image.db`）/图片（V1/V2/WxAM 降级缩略图）/本地表情（4.x AES-128-CBC/明文/V1/降级缩略图）/语音（`media_*.db` SILK -> 24kHz WAV）复用 `AccountMediaCache` 懒解码与诚实降级统计
- [x] 2.3 实现消息脱敏映射（彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性，覆盖全部 16 种 `MessageKind`）、JSONP 安全序列化（转义 `</` -> `<\/`、`<!--` -> `<\!--`、`\u2028`/`\u2029`）与按账号/会话/自然月（`YYYY-MM`）写入 `data/manifest.js` 与 `data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js`
- [x] 2.4 实现纯 `file://` 双击直开静态 `index.html` 模板（零外部 CDN/字体/脚本，原生 JS `window.__MEMOTRACE_REGISTER_MANIFEST__` / `window.__MEMOTRACE_REGISTER_CHUNK__` 注册、全 `textContent` 安全 DOM 渲染、本地搜索、`MergedForward` 递归弹窗、图片灯箱、语音 `<audio controls>` 与深浅主题切换）
- [x] 2.5 实现多账号/单账号/全账号与会话/时间区间筛选、协作式取消与进度回调、`<output_dir>` 禁止与 `xwechat_files` 或工作区 `accounts/<id>/db` 重叠的安全校验，并在 `crates/core-export` 补充完整单元测试且通过 `cargo test -p memotrace-core-export`

## 3. `crates/cli` 命令行导出与合成演示

- [x] 3.1 新增 `crates/cli/src/cmd_export.rs` 并接入 `crates/cli/src/main.rs`，实现 `memotrace-cli export html --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media]` 与 `memotrace-cli export demo-html`
- [x] 3.2 在 `crates/cli` 补充导出与路径安全拒绝的端到端单元测试，通过 `cargo test -p memotrace-cli`

## 4. `src-tauri/` 桌面导出状态管理与 IPC 命令

- [x] 4.1 新增 `src-tauri/src/export.rs`，实现 `ExportState`（全局互斥防重入 + 取消令牌）、按导出账号获取 `ViewerState::acquire_read_guard` 防解密写锁竞争及单账号完成后立即 `drop` 擦除导出密钥，实现 `list_exportable_accounts`、`list_export_account_sessions`、`run_html_export`（推送 `"export:progress"` 事件）与 `cancel_export` 核心逻辑
- [x] 4.2 在 `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs` 注册 `ExportState` 及上述 4 个 `spawn_blocking` 命令，并在 `src-tauri` 补充集成单测（覆盖 `ExportState` 互斥、`ViewerState` 读守卫协调、路径重叠拦截、进度回调与协作取消），通过 `cargo test -p memotrace-app`

## 5. `src/` React 离线导出工作台与主导航激活

- [x] 5.1 扩展 `src/lib/tauri.ts` 与纯浏览器合成演示模块（对齐 4 个导出命令 DTO、`"export:progress"` 事件监听及 `!isDesktopHost()` 下的 `wxid_synthetic_*` 合成演示数据）
- [x] 5.2 新增 `src/components/export/ExportWorkspace.tsx`（多账号勾选、单账号会话勾选、时间范围、媒体开关、文件夹选择、实时进度与取消，预留 Markdown 与 JSON 格式 Tab），并在 `src/App.tsx` 将 `export` 升入 `PRIMARY_NAV`（`M3 已就绪`）

## 6. 本地门禁校验与真机人工验收

- [x] 6.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [ ] 6.2 在 Windows 桌面窗口实测导出并在浏览器双击 file:// index.html 验证分片加载与多媒体渲染（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 6 节检查（真机未实测项按项目留痕规范如实保留未勾选状态）后，执行 `npx --yes @fission-ai/openspec archive add-html-export` 归档并合入主规范。
