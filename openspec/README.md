# OpenSpec 规范索引

本目录采用 **OpenSpec** 管理 MemoTrace（Tauri v2 + Rust 社区重写版）的需求基线与小切片增量演进。

## 变更命名规范

- **统一格式**：`<init|add|fix|refactor>-<1~2词>`（全小写英文 kebab-case，每个变更聚焦单一可独立验证与归档的小切片）。
- **前缀语义**：

| 前缀 | 含义 | 示例 |
| :--- | :--- | :--- |
| `init` | 初始化新模块、工程骨架或基础设施 | `init-tauri-shell` |
| `add` | 新增独立功能切片或能力域 | `add-db-decrypt`、`add-key-provider` |
| `fix` | 修复缺陷、版本偏移漂移或兼容异常 | `fix-wxam-header` |
| `refactor` | 结构重构、性能或依赖优化（不改外部语义） | `refactor-db-pool` |

- **语言约定**：仅变更目录名、能力域 ID 与 OpenSpec 校验器必需的结构关键字（`## Purpose`、`## ADDED Requirements`、`### Requirement:`、`#### Scenario:`、`- **WHEN**`、`- **THEN**`、`MUST`）使用英文规范，所有文档标题、正文与下表均使用精简中文。

## 小切片变更对照表

> 说明：6-crate Cargo Workspace 初始骨架与 `memotrace-cli doctor` 已在 `main` 基线中就绪；底层核心探针拆分为 4 个独立小切片并行/按序推进。

| 变更切片 | 所属阶段 | 对应能力域 | 中文说明与范围 | 状态 |
| :--- | :--- | :--- | :--- | :--- |
| [add-db-decrypt](./changes/add-db-decrypt/proposal.md) | M0 核心底座 | `sqlcipher-decrypt` | `core-crypto` SQLCipher 4 并行增量解密、原子落盘与 `decrypt` 探针 | 进行中 |
| [add-key-provider](./changes/add-key-provider/proposal.md) | M0 核心底座 | `key-provider` | `core-key` 最小权限只读扫 Key、HMAC 自检、DPAPI 缓存与 `providers/` 协议 | 进行中 |
| [add-message-db](./changes/add-message-db/proposal.md) | M0 核心底座 | `message-db` | `core-db` 账号探测、`contact`/`session`/`message_*` 分片读取与 Zstd 解压 | 进行中 |
| [add-media-decode](./changes/add-media-decode/proposal.md) | M0 核心底座 | `media-decode` | `core-media` V1/动态 V2 图片直解、WxAM 拆包降级与内嵌 SILK→WAV | 进行中 |
| `init-tauri-shell` | M1 桌面壳层 | — | 初始化 Tauri v2 + React / Vite / Tailwind / shadcn/ui 宿主工程与设置持久化 | 规划中 |
| `add-setup-wizard` | M1 桌面壳层 | `key-provider`、`sqlcipher-decrypt` | 4 步引导初始化界面、自定义工作目录与错误诊断提示 | 规划中 |
| `add-chat-viewer` | M2 浏览检索 | `message-db`、`media-decode` | 三栏聊天浏览器、`@tanstack/react-virtual` 虚拟滚动与自定义媒体协议 | 规划中 |
| `add-fts-search` | M2 浏览检索 | `message-db` | 基于 SQLite FTS5 的本地全文检索与结果定位跳转 | 规划中 |
| `add-html-export` | M3 离线导出 | `exporter` | 离线 HTML 资源目录导出（气泡、语音内嵌播放、引用跳转、时间轴） | 规划中 |
| `add-data-export` | M3 离线导出 | `exporter` | Markdown 归档与带 `next_since` 增量游标的结构化 JSON 导出 | 规划中 |
| `add-ffmpeg-ci` | M4 构建更新 | `media-decode` | CI 构建期下载校验 LGPL 裁剪版 `ffmpeg` 并作为 Tauri sidecar 打包 | 规划中 |
| `add-auto-updater` | M4 构建更新 | `updater` | 集成 `tauri-plugin-updater`、minisign 验签更新、代理与手动开关设置 | 规划中 |

## 核心能力域（`openspec/specs/`）对照表

| 能力域 ID | 中文名称 | 对应模块 | 职责边界 |
| :--- | :--- | :--- | :--- |
| `sqlcipher-decrypt` | 数据库增量解密 | `crates/core-crypto` | SQLCipher 4 逐库 PBKDF2-HMAC-SHA512 派生、AES-256-CBC 解密、增量跳过与原子落盘 |
| `key-provider` | 密钥获取与保险库 | `crates/core-key` | 只读内存扫描、手动填 Key、`providers/` 本地 CLI 协议、HMAC 自检与 DPAPI 加密缓存 |
| `message-db` | 聊天库读取与检索 | `crates/core-db` | 微信 4.x 分片库读取、跨分片发送者解析、Zstd/XML/Protobuf 解析与 FTS5 搜索索引 |
| `media-decode` | 媒体离线解码 | `crates/core-media` | V1 与动态 V2 图片离线派生、WxAM 拆包交 `ffmpeg` 与缩略图降级、内嵌 SILK→WAV 转码 |
| `exporter` | 离线归档导出 | `crates/core-export` | HTML 离线资源包、Markdown 归档、结构化 JSON（游标增量）导出 |
| `updater` | 签名检查与更新 | `src-tauri` | 基于 `tauri-plugin-updater` 的 GitHub Releases 检查、minisign 验签与代理/开关控制 |

## 常用校验与工作流命令

```powershell
# 查看当前活跃切片与已归档主规范
npx --yes @fission-ai/openspec list
npx --yes @fission-ai/openspec list --specs

# 查看单个切片进度
npx --yes @fission-ai/openspec status --change add-db-decrypt

# 严格校验全部规范（CI 必跑）
npx --yes @fission-ai/openspec validate --all --strict --no-interactive

# 某小切片完成并验收后，立即归档并合入 openspec/specs/
npx --yes @fission-ai/openspec archive add-db-decrypt
```
