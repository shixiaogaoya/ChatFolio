# 提案：add-office-export（CSV / XLSX、DOCX、TXT 与联系人名录离线导出）

## 背景与目标

在 `add-html-export`、`add-markdown-json-export` 与 `add-video-file` 已构建统一离线归档与媒体携带底座后，部分用户仍需要将微信聊天记录与联系人名录导出为常见办公与文本归档格式，以便在 Excel、WPS、Word、记事本或数据透视表等本地工具中归档、统计、打印与二次检索。

本切片在坚持「核心零联网」「源目录与工作区严格只读」与「零外部 Office 安装依赖」的前提下，为 `core-export`、`chatfolio-cli`、`src-tauri` 与前端 `ExportWorkspace` 新增五种离线办公导出能力：**CSV、XLSX、DOCX、TXT 纯文本归档、联系人名录（CSV + XLSX）**。

## 变更范围

- **核心导出引擎（`crates/core-export`）**：
  - 复用仓库既有锁定依赖（`flate2` + `crc32fast`）实现纯安全 Rust ZIP32 / OOXML 打包器 `ooxml_zip.rs` 与 XML 1.0 控制字符清洗转义，不引入任何网络库或 C 依赖。
  - 新增 `OfficeExportFormat`（`csv`、`xlsx`、`docx`、`txt`、`contacts`）、`OfficeExportRequest`、`OfficeExportReport` 与 `export_accounts_office`，并兼容扩展 `ExportFormat`。
  - 支持统一多账号/会话/时间范围筛选、OWASP CSV 公式注入中和、`inlineStr` 防公式求值、XLSX 单表百万行自动分表、全部 16 种消息类型脱敏排版、联系人与会话活跃度交叉汇总及输出目录重叠拦截。
- **命令行工具（`crates/cli`）**：
  - `chatfolio-cli export` 扩展 `csv`、`xlsx`、`docx`、`txt`、`contacts` 子命令，支持与既有导出一致的筛选与安全参数。
- **桌面宿主与前端（`src-tauri` & `src/`）**：
  - 新增并注册 `run_office_export`（复用 `ExportState` 防重入、`ViewerState::acquire_read_guard` 与 `"export:progress"` 事件）。
  - `ExportWorkspace` 新增 5 个格式 Tab，支持桌面端实时导出与浏览器合成预览演示（仅使用 `wxid_synthetic_*` 合成数据）。

## 非目标与边界

- 不调用本地 Excel / Word / COM 自动化接口，不依赖操作系统预设 Office 软件。
- 不向任何外网发送数据，不回显 `aes_key` 或 `Quote` 原始 XML 敏感属性，不修改微信 `xwechat_files` 与工作区 `accounts/<id>/db`。
