# OpenSpec 规范索引

本目录采用 **OpenSpec** 管理 ChatFolio（Tauri v2 + Rust 社区重写版）的需求基线与小切片增量演进。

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

> 说明：6-crate Cargo Workspace 与 M0–M8、V2.1 实时同步及纯净版双轨发布共 31 个切片均已完成本地门禁验收并归档至 `openspec/specs/`（其中需真实微信 4.x 真机环境或真实 GitHub Actions 打包发布的验收项均在各自归档 `tasks.md` 中如实保留 `[ ]` 留痕）。

| 变更切片 | 所属阶段 | 对应能力域 | 中文说明与范围 | 状态 |
| :--- | :--- | :--- | :--- | :--- |
| [add-db-decrypt](./changes/archive/2026-11-29-add-db-decrypt/proposal.md) | M0 核心底座 | `sqlcipher-decrypt` | `core-crypto` SQLCipher 4 并行增量解密、运行期 `-wal` 帧解密合并、原子落盘与 `decrypt` 探针 | 已归档（含未实测留痕） |
| [add-key-provider](./changes/archive/2026-11-29-add-key-provider/proposal.md) | M0 核心底座 | `key-provider` | `core-key` `KeySet` 模型（单主/Per-DB/离线 V2 兜底）、只读扫 Key、HMAC 自检、DPAPI 缓存与 `providers/` `stdin`/`stdout` JSON 协议 | 已归档 |
| [add-message-db](./changes/archive/2026-11-29-add-message-db/proposal.md) | M0 核心底座 | `message-db` | `core-db` 读取 `contact`/`session`/`message_*`/`media_*`/`head_image`/`hardlink`、Zstd/XML 解码、`Emoji`/`MergedForward`/只读卡片与游标接口 | 已归档 |
| [add-media-decode](./changes/archive/2026-11-29-add-media-decode/proposal.md) | M0 核心底座 | `media-decode` | `core-media` V1/动态 V2（`kvcomm` 或离线 `KeySet` 兜底+样本头校验）、WxAM（`wxgf`）拆包降级与内嵌 SILK v3 双入口转 WAV | 已归档 |
| [fix-v42-key](./changes/archive/2026-11-29-fix-v42-key/proposal.md) | M0 核心底座 | `sqlcipher-decrypt`、`key-provider` | `core-crypto` 增加 `raw_enc_key` 直解与 `passphrase` 双模式兼容，`core-key` 增加纯 `0x0410` 只读微信 4.1.10+/4.2 `Config.Cipher` 对象链规则表 | 已归档（含未实测留痕） |
| [init-ci](./changes/archive/2026-11-29-init-ci/proposal.md) | M0 核心底座 | — | CI 自动执行 OpenSpec 严格校验、`clippy`/`test`、`core-*` 零网络审计与隐私/大二进制门禁 | 已归档 |
| [init-tauri-shell](./changes/archive/2026-11-29-init-tauri-shell/proposal.md) | M1 桌面壳层 | — | 初始化 Tauri v2 + React / Vite / Tailwind / shadcn/ui 宿主工程与 `config.json` 持久化 | 已归档 |
| [add-setup-wizard](./changes/archive/2026-11-29-add-setup-wizard/proposal.md) | M1 桌面壳层 | `key-provider`、`sqlcipher-decrypt` | 引导初始化界面、本机多账号切换、手动指定离线 `xwechat_files` 目录+手填密钥导入与错误诊断 | 已归档 |
| [add-chat-viewer](./changes/archive/2026-11-29-add-chat-viewer/proposal.md) | M2 浏览检索 | `message-db`、`media-decode` | 三栏聊天浏览器、`@tanstack/react-virtual` 虚拟滚动、合并转发/只读卡片渲染与媒体懒加载 | 已归档（含未实测留痕） |
| [add-fts-search](./changes/archive/2026-11-29-add-fts-search/proposal.md) | M2 浏览检索 | `message-db` | 独立 `fts.db` + Rust 轻量 CJK 单字与英数原词预分词写入 FTS5（1–2 字短词查询与游标增量追加） | 已归档（含未实测留痕） |
| [add-sync-manager](./changes/archive/2026-11-29-add-sync-manager/proposal.md) | M2 浏览检索 | `sqlcipher-decrypt`、`message-db`、`media-decode` | 日常一键增量刷新（含 `-wal` 合并与游标同步）及媒体缓存统计与按需清理 | 已归档（含未实测留痕） |
| [fix-emoji-cache](./changes/archive/2026-11-29-fix-emoji-cache/proposal.md) | M2 浏览检索 | `media-decode`、`message-db` | 修复微信 4.x 分桶表情目录探测、`EmoticonKeySpec`/`AES-128-CBC` 离线解密、MD5 多大小写/`packed_hints` 兼容及 `Thumb` 诚实降级展示 | 已归档（含未实测留痕） |
| [add-html-export](./changes/archive/2026-11-29-add-html-export/proposal.md) | M3 离线导出 | `exporter` | 纯 `file://` 双击直开按月/JSONP `<script>` 分片 HTML 导出、内容哈希去重 `assets/`、单/多/全账号与时间筛选及媒体携带开关 | 已归档（含未实测留痕） |
| [add-data-export](./changes/archive/2026-11-29-add-data-export/proposal.md) | M3 离线导出 | `exporter` | 单/多选/全账号与时间区间筛选的 Markdown 归档及带 `next_since` 增量游标的结构化 JSON 导出 | 已归档（含未实测留痕） |
| [add-ffmpeg-ci](./changes/archive/2026-11-30-add-ffmpeg-ci/proposal.md) | M4 构建更新 | `media-decode` | CI 构建期下载校验 LGPL 裁剪版 `ffmpeg` 并作为 Tauri sidecar 打包与运行期集成 | 已归档（含未实测留痕） |
| [add-auto-updater](./changes/archive/2026-11-30-add-auto-updater/proposal.md) | M4 构建更新 | `updater` | 集成 `tauri-plugin-updater`、minisign 验签更新、代理脱敏与便携模式保护 | 已归档（含未实测留痕） |
| [add-release-bundle](./changes/archive/2026-11-30-add-release-bundle/proposal.md) | M4 构建更新 | `updater` | Windows NSIS 安装版 + 免安装便携版（Portable ZIP）打包、便携路径隔离与公开首发脱敏核验 | 已归档（含未实测留痕） |
| [fix-viewer-ux](./changes/archive/2026-11-30-fix-viewer-ux/proposal.md) | 修复打磨 | `message-db` | 修复媒体二进制 IPC/CSP、过滤并收纳折叠群聊、导出默认下载目录及精简界面文案 | 已归档（含真机未实测留痕） |

## V2 演进规划（M5–M8，仅面向微信 PC 4.x+）

- **版本边界**：仅适配 Windows **微信 PC 4.x+**（不支持 3.x 客户端），保留从 3.x 原地升级至 4.x 老账号的历史 V1 `.dat` 媒体只读解码兜底。
- **接入与维护边界**：保留现有 `0x0410` 只读扫 Key、手填密钥与 `providers/*/provider.json` 外部扩展三通道，并在 V2 补充 4.x+ 可外置扫 Key 规则表与明文 SQLite 目录直导作为互补入口。
- **AI 与零联网边界**：`crates/core-*` 核心层维持严格零联网；仅 `src-tauri` 桌面宿主层允许用户在显式开启后接入本机推理服务（Ollama / LM Studio）或自填 BYOK 云端 API，执行前强制展示隐私脱敏预览与字数/Token 估算（工程红线说明已同步更新）。

| 变更切片 | 所属阶段 | 对应能力域 | 中文说明与范围 | 状态 |
| :--- | :--- | :--- | :--- | :--- |
| [`add-image-emoji`](./changes/archive/2026-12-01-add-image-emoji/proposal.md) | M5 媒体完善与 4.x 适配 | `media-decode`、`message-db`、`key-provider` | 图片灯箱（缩放/旋转/画廊翻页/另存原图）与合并转发子媒体预览；解除 `WxAM` 单帧限制支持动图（GIF/WebP）表情；为 `KeySet`/`vault.dpapi` 补齐离线表情密钥兜底并只读关联 `emoticon.db` | 已归档（含未实测留痕） |
| [`add-voice-enhance`](./changes/archive/2026-12-01-add-voice-enhance/proposal.md) | M5 媒体完善与 4.x 适配 | `media-decode`、`message-db` | 语音播放进度拖动、倍速播放（1.25x/1.5x/2x）、自动连播与单条另存 WAV；解析微信 4.x 本地语音转文字缓存（存在时展示于气泡并接入独立 `fts.db` 检索） | 已归档（含未实测留痕） |
| [`add-video-file`](./changes/archive/2026-12-01-add-video-file/proposal.md) | M5 媒体完善与 4.x 适配 | `media-decode`、`message-db`、`exporter` | 浏览端受控本地视频播放与文件附件定位打开；导出端 `MediaExportOptions` 扩展原视频与文件附件携带开关、单文件阈值及体积预算控制 | 已归档（含未实测留痕） |
| [`add-key-rules`](./changes/archive/2026-12-01-add-key-rules/proposal.md) | M5 媒体完善与 4.x 适配 | `key-provider` | 将 4.x+ 扫 Key `ConfigCipherRule` 升级为可外置 JSON 规则表与脱敏版本探测诊断（`doctor`），并补充“已解密明文 SQLite 目录直导”互补入口 | 已归档（含未实测留痕） |
| [`add-office-export`](./changes/archive/2026-12-01-add-office-export/proposal.md) | M6 办公导出与 HTML 增强 | `exporter` | 新增 CSV / XLSX、DOCX、TXT 纯文本与联系人名录离线导出（统一时间/会话筛选、脱敏与路径安全校验） | 已归档（含未实测留痕） |
| [`add-html-enhance`](./changes/archive/2026-12-01-add-html-enhance/proposal.md) | M6 办公导出与 HTML 增强 | `exporter` | 增强 `file://` 离线 HTML：跨月/全会话搜索、日期时间轴与日历快速跳转、引用定位原文、微信内置文本表情一致渲染及动图/视频附件联动 | 已归档（含未实测留痕） |
| [`add-chat-stats`](./changes/archive/2026-12-01-add-chat-stats/proposal.md) | M7 纯离线统计与年报 | `analytics` | 纯离线统计引擎与数据洞察视图：消息总量/收发比、联系人与群成员互动排行、24×7 活跃热力图、连续聊天天数、媒体分布与本地中文分词词云 | 已归档（含未实测留痕） |
| [`add-annual-report`](./changes/archive/2026-12-01-add-annual-report/proposal.md) | M7 纯离线统计与年报 | `analytics`、`exporter` | 个人/双人年度报告（年度关键词、早晚聊天作息、高频表情与互动画像），支持桌面端交互预览与 `file://` 纯离线静态 HTML 分享导出 | 已归档（含未实测留痕） |
| [`add-ai-corpus`](./changes/archive/2026-12-01-add-ai-corpus/proposal.md) | M8 AI 语料与对话分析 | `exporter`、`analytics` | 纯离线 AI 语料导出引擎：按对话间隔切窗、连发合并、系统噪声过滤，输出 JSONL（ChatML / ShareGPT）与 Prompt 包及可配置隐私脱敏管道 | 已归档（含未实测留痕） |
| [`add-ai-analysis`](./changes/archive/2026-12-01-add-ai-analysis/proposal.md) | M8 AI 语料与对话分析 | `ai-analysis` | 桌面宿主层（`src-tauri`）默认关闭的对话分析工作台：关系摘要、话题聚类、待办提取、情绪趋势与自定义问答，支持本机 Ollama / BYOK 云端 API 且发送前强制脱敏预览 | 已归档（含未实测留痕） |

## V2.1 实时同步演进规划

| 变更切片 | 所属阶段 | 对应能力域 | 中文说明与范围 | 状态 |
| :--- | :--- | :--- | :--- | :--- |
| [`add-wal-fastsync`](./changes/archive/2026-12-03-add-wal-fastsync/proposal.md) | V2.1 实时自动同步 | `sqlcipher-decrypt` | `core-crypto` WAL-only 增量帧快路径直补、`.cfpatch` 崩断回滚与启动自愈、`DerivedDbKeyCache` 与两阶段锁外准备提交接口 | 已归档（含未实测留痕） |
| [`add-live-sync`](./changes/archive/2026-12-03-add-live-sync/proposal.md) | V2.1 实时自动同步 | `live-sync` | 本机账号启动默认开启的被动只读监听防抖引擎、保活视频流的瞬时切换守卫、延迟 FTS 合并与聊天界面无感增量刷新 | 已归档（含未实测留痕） |
| [`add-lite-bundle`](./changes/archive/2026-12-04-add-lite-bundle/proposal.md) | M4 构建更新增强 | `updater`、`media-decode` | 自定义 NSIS 升级直覆、完整版/纯净版（Lite）双变体构建与双轨自更新隔离、系统 `PATH` 自动探测 `ffmpeg` | 已归档（含未实测留痕） |

## 工作目录统一布局

所有运行期数据严格隔离于用户指定工作目录，不写入或锁定原始 `xwechat_files`；V1 同时支持本机多账号切换与手动指定离线目录加手填密钥导入：

```text
workspace/
├── config.json                  # 全局配置（工作目录、当前账号、更新与代理偏好）
├── providers/                   # 外部 KeyProvider 扩展目录（providers/*/provider.json）
└── accounts/
    └── <account_id>/            # 按账号隔离的本地数据目录
        ├── db/                  # 解密后的数据库副本（含 -wal 帧解密合并）
        ├── media-cache/         # 按内容哈希去重的本地解码媒体缓存
        ├── fts.db               # 独立 SQLite FTS5 预分词检索库
        ├── vault.dpapi          # Windows DPAPI 加密的 KeySet 缓存
        └── manifest.json        # 账号来源、同步状态、增量游标与缓存元数据
```

## 核心能力域（`openspec/specs/`）对照表

| 能力域 ID | 中文名称 | 对应模块 | 职责边界 |
| :--- | :--- | :--- | :--- |
| `sqlcipher-decrypt` | 数据库增量解密 | `crates/core-crypto` | SQLCipher 4 逐库 PBKDF2-HMAC-SHA512 派生、AES-256-CBC 并行增量解密、运行期 `-wal` 帧解密合并与原子落盘 |
| `key-provider` | 密钥获取与保险库 | `crates/core-key` | 统一 `KeySet` 模型（单主/Per-DB/离线 V2 兜底）、只读内存扫描、手动填 Key、`providers/*/provider.json`（`stdin`/`stdout` JSON）、HMAC 自检与 `vault.dpapi` |
| `message-db` | 聊天库读取与检索 | `crates/core-db` | 读取 `contact`/`session`/`message_*`/`media_*`/`head_image`/`hardlink`，Zstd/XML 解码、`Emoji`（仅本地缓存）/`MergedForward`/只读卡片及独立 `fts.db` 预分词检索 |
| `media-decode` | 媒体离线解码 | `crates/core-media` | V1 异或与动态 V2（`kvcomm` 或离线 `KeySet` 兜底+样本头校验）、WxAM（`wxgf`）拆包交外部 LGPL `ffmpeg` 与缩略图降级、内嵌 SILK v3 双入口（内存 BLOB/文件）直转 WAV |
| `exporter` | 离线归档导出 | `crates/core-export` | 单/多选/全账号与时间区间导出：`file://` 按月/JSONP 分片 HTML（哈希去重 `assets/`、跨月搜索、时间轴、媒体开关）、Markdown 归档、游标 JSON、Office（CSV/XLSX/DOCX/TXT/联系人）、静态年报及 AI 脱敏语料（JSONL/Prompt） |
| `updater` | 签名检查与发布 | `src-tauri` | 基于 `tauri-plugin-updater` 的完整版 / 纯净版双轨 `minisign` 验签更新、代理/开关控制，以及 NSIS 原地覆盖与 Portable ZIP 发布核验 |
| `analytics` | 离线统计与年报 | `crates/core-db` / `src-tauri` / `src` | 纯离线消息统计、群成员发言占比、互动排行、本地分词词云及个人/双人年度报告生成与静态导出 |
| `ai-analysis` | 对话分析工作台 | `src-tauri` / `src` | 默认关闭；开启后一键串联本地非聊天群过滤、隐私脱敏校验与本机 Ollama / BYOK HTTPS 接口分析，支持安全 Markdown 渲染与离线 HTML 报告导出（核心层仍严格零联网） |
| `live-sync` | 实时自动同步 | `src-tauri` / `src` | 微信本机账号被动只读监听、防抖单飞、非侵入瞬时切换、延迟 FTS 追平及聊天界面无感增量刷新 |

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
