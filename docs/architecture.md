# ChatFolio 架构与技术说明

本文档说明 ChatFolio（社区开源重写版）的分层架构、Rust 核心 crates 职责、桌面宿主与便携模式边界、密钥获取与验真流程、工作目录布局以及外部 `KeyProvider` 协议概要。各小切片规格与验收标准以 [openspec/README.md](../openspec/README.md) 为准。

## 分层架构

前端基于 React + TypeScript + Vite + Tailwind + shadcn/ui，通过受控 Tauri IPC（含二进制响应送达本地解码媒体，不开放宽泛 `assetProtocol`）与 `src-tauri` 宿主通信；核心解密、解码、检索与导出逻辑全部下沉在 `crates/core-*` 纯离线工作区中。

```mermaid
flowchart TD
    UI["src/ 前端界面 (React + TypeScript + Vite + Tailwind + shadcn/ui)"]
    Host["src-tauri/ 桌面宿主 (Tauri v2、便携隔离、实时同步、AI 分析工作台、FFmpeg、双轨 updater)"]
    UI -->|"受控 Tauri IPC / 二进制流"| Host

    subgraph crates["crates/ Rust 纯离线核心层与 CLI（严格零网络）"]
        Crypto["core-crypto (SQLCipher 4 并行解密、WAL 快路径、HMAC、原子落盘)"]
        Key["core-key (KeySet、只读扫描、规则表、providers/、vault.dpapi)"]
        Db["core-db (分片库/附属库读取、Zstd/XML 解码、fts.db、离线统计与年报)"]
        Media["core-media (V1/V2/4.x 表情解密、WxAM 动图拆包、SILK 转 WAV)"]
        Export["core-export (分片 HTML、Markdown、JSON、Office、年报与 AI 脱敏语料)"]
        Cli["cli (chatfolio-cli 探针与自检入口)"]
    end

    Host --> crates
```

## 核心 crate 与宿主职责

| 模块 | 核心职责 | 关键实现与技术边界 | 对应切片 |
| :--- | :--- | :--- | :--- |
| `core-crypto` | 数据库解密与完整性校验 | SQLCipher 4 并行增量解密、运行期 `-wal` 帧解密合并与 WAL-only 增量快路径（`.cfpatch` 崩断自愈）、`raw_enc_key` 与 `passphrase` 双模式兼容、首页 HMAC-SHA512 校验、`.tmp` 原子落盘 | [add-db-decrypt](../openspec/changes/archive/2026-11-29-add-db-decrypt/proposal.md)、[fix-v42-key](../openspec/changes/archive/2026-11-29-fix-v42-key/proposal.md)、[add-wal-fastsync](../openspec/changes/archive/2026-12-03-add-wal-fastsync/proposal.md) |
| `core-key` | 密钥模型与分级获取 | `KeySet`（单主 / Per-DB / 离线 V2 兜底 / 表情密钥）、`0x0410` 只读内存扫描与外置 JSON 规则表、手填、明文 SQLite 直导、DPAPI `vault.dpapi`、`providers/*/provider.json` 扩展协议 | [add-key-provider](../openspec/changes/archive/2026-11-29-add-key-provider/proposal.md)、[fix-v42-key](../openspec/changes/archive/2026-11-29-fix-v42-key/proposal.md)、[add-key-rules](../openspec/changes/archive/2026-12-01-add-key-rules/proposal.md) |
| `core-db` | 消息分片库读取、检索与统计 | 读取 `contact`/`session`/`message_*`/`media_*`/`head_image`/`hardlink`/`emoticon`；Zstd/XML 解码、16 种消息类型、语音转文字缓存与合并转发递归；独立 `fts.db`（Rust CJK 单字 + 英数原词预分词写入 SQLite FTS5）；纯离线数据洞察统计与多年度报告引擎 | [add-message-db](../openspec/changes/archive/2026-11-29-add-message-db/proposal.md)、[add-fts-search](../openspec/changes/archive/2026-11-29-add-fts-search/proposal.md)、[add-chat-stats](../openspec/changes/archive/2026-12-01-add-chat-stats/proposal.md)、[add-annual-report](../openspec/changes/archive/2026-12-01-add-annual-report/proposal.md) |
| `core-media` | 离线媒体解码与降级 | V1 异或、动态 V2（`kvcomm` 或离线 `KeySet` 兜底 + 样本魔数头校验）、微信 4.x `AES-128-CBC` 自定义表情、WxAM（`wxgf`）拆包交外部 LGPL `ffmpeg`（支持动图，不可解返回 `FallbackThumbnail`）、内嵌 SILK v3 双入口直转 24kHz WAV（支持倍速/连播/另存）及缓存统计清理 | [add-media-decode](../openspec/changes/archive/2026-11-29-add-media-decode/proposal.md)、[fix-emoji-cache](../openspec/changes/archive/2026-11-29-fix-emoji-cache/proposal.md)、[add-image-emoji](../openspec/changes/archive/2026-12-01-add-image-emoji/proposal.md)、[add-voice-enhance](../openspec/changes/archive/2026-12-01-add-voice-enhance/proposal.md)、[add-video-file](../openspec/changes/archive/2026-12-01-add-video-file/proposal.md) |
| `core-export` | 多格式离线导出 | 单/多/全账号与时间区间筛选；`file://` 按月 JSONP 分片 HTML（跨账号内容哈希去重 `assets/`、跨月搜索、时间轴、防 XSS 注入与媒体开关）、Markdown 归档、带 `next_since` 游标 JSON、Office（CSV/XLSX/DOCX/TXT/联系人）、静态年报与 AI 脱敏语料（JSONL/Prompt） | [add-html-export](../openspec/changes/archive/2026-11-29-add-html-export/proposal.md)、[add-data-export](../openspec/changes/archive/2026-11-29-add-data-export/proposal.md)、[add-office-export](../openspec/changes/archive/2026-12-01-add-office-export/proposal.md)、[add-html-enhance](../openspec/changes/archive/2026-12-01-add-html-enhance/proposal.md)、[add-ai-corpus](../openspec/changes/archive/2026-12-01-add-ai-corpus/proposal.md) |
| `cli` | 本地自检与核心探针 | `chatfolio-cli` 提供 `doctor`、`decrypt`、`scan-key`、`inspect-db`、`decode-media` 与 `export` 子命令，用于离线自检与合成样本验证 | M0–M5 各切片 |
| `src-tauri` | 桌面宿主、实时同步、AI 与双轨更新 | 引导初始化、三栏浏览与实时被动监听增量同步、读写守卫、`Custom > Sidecar > SystemPath > None` LGPL `ffmpeg` 解析、便携模式（`.chatfolio-portable`）隔离、默认关闭的完整版/纯净版双轨 `minisign` 验签更新与 NSIS 原地覆盖，以及默认关闭的可选 AI 分析工作台（`ai-api-key.dpapi`、`models.dev` 离线模型库、本地过滤脱敏校验、安全 Markdown 与离线 HTML 报告导出） | [add-ffmpeg-ci](../openspec/changes/archive/2026-11-30-add-ffmpeg-ci/proposal.md)、[add-auto-updater](../openspec/changes/archive/2026-11-30-add-auto-updater/proposal.md)、[add-release-bundle](../openspec/changes/archive/2026-11-30-add-release-bundle/proposal.md)、[add-ai-analysis](../openspec/changes/archive/2026-12-01-add-ai-analysis/proposal.md)、[add-live-sync](../openspec/changes/archive/2026-12-03-add-live-sync/proposal.md)、[add-lite-bundle](../openspec/changes/archive/2026-12-04-add-lite-bundle/proposal.md) |

## 密钥获取与验真流程

`core-key` 支持只读内存扫描、手动导入与外部 `KeyProvider` 三种候选密钥来源；所有候选密钥均需通过 `core-crypto` 对目标库首页的 HMAC-SHA512 校验，校验通过后才写入 `KeySet` 与 `vault.dpapi`。

```mermaid
sequenceDiagram
    actor User as "用户"
    participant App as "桌面端"
    participant CoreKey as "core-key"
    participant Provider as "外部 Provider"
    participant CoreCrypto as "core-crypto"
    participant Vault as "vault.dpapi"

    User->>App: "发起本机扫描 / 手填密钥 / 启用 Provider"
    App->>CoreKey: "请求获取账号密钥"
    alt "本机只读内存扫描"
        CoreKey->>CoreKey: "以 0x0410 只读权限扫描候选密钥"
    else "手动输入密钥"
        User-->>CoreKey: "传入单主密钥或 Per-DB 映射"
    else "外部 KeyProvider (用户确认后)"
        CoreKey->>Provider: "通过 stdin 传入账号上下文 JSON"
        Provider-->>CoreKey: "通过 stdout 返回单行候选密钥 JSON"
    end
    CoreKey->>CoreCrypto: "对目标数据库首页执行 HMAC-SHA512 验真"
    alt "验真通过"
        CoreCrypto-->>CoreKey: "确认密钥有效并写入 KeySet"
        CoreKey->>Vault: "使用 Windows DPAPI 加密保存"
        Vault-->>App: "返回就绪状态与 8 位指纹"
    else "验真失败"
        CoreCrypto-->>App: "拒绝写入并返回诊断信息"
    end
```

## 统一工作目录与便携模式布局

工作目录与微信 `xwechat_files` 原目录相互隔离，源目录全程只读：
- **安装版（`installed`）**：配置与默认工作目录位于 `%LOCALAPPDATA%\ChatFolio\workspace`（用户可在引导或设置页自定义独立目录）。
- **便携版（`portable`）**：当程序同目录存在常规非符号链接标记文件 `.chatfolio-portable` 且程序目录不在微信源目录内时，配置与工作目录自动隔离至程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%`，且更新器允许只读检查但拦截自动覆写。

```text
workspace/
├── config.json                  # 全局配置（工作目录、当前账号、主题、实时同步与更新偏好等）
├── ai-analysis.json             # （可选）AI 对话分析配置与模型端点（不含明文 API Key）
├── ai-api-key.dpapi             # （可选）Windows DPAPI 加密保存的 BYOK API Key
├── providers/                   # 外部 KeyProvider 扩展目录（安装目录或工作目录下）
│   └── <provider_id>/
│       └── provider.json        # 扩展元数据与可执行入口声明
└── accounts/
    └── <account_id>/            # 按账号隔离的数据目录（含本机多账号与离线导入账号）
        ├── db/                  # 解密后的 SQLCipher 4 数据库副本（含 -wal 合并结果）
        ├── media-cache/         # 按需懒解码与内容哈希去重的本地媒体缓存
        ├── fts.db               # 独立 SQLite FTS5 全文检索库（Rust 预分词）
        ├── vault.dpapi          # Windows DPAPI 加密保存的 KeySet 凭据缓存
        └── manifest.json        # 账号来源、同步状态、增量游标与缓存元数据
```

## 外部 `KeyProvider` 协议概要

当只读内存扫描无法命中或用户选择接入外部密钥提供程序时，主程序扫描安装目录与工作目录下的 `providers/*/provider.json`，并在用户显式确认后拉起对应本地子进程：

- **通信方式**：通过 `stdin` 传入账号上下文 JSON，并从 `stdout` 读取单行 JSON 响应；**严禁通过命令行参数传递任何密钥**。
- **鉴权与验真**：返回候选密钥（兼容单主密钥、Per-DB Key 映射与可选离线 V2 图片密钥）后，必须由 `core-crypto` 对目标库首页执行 HMAC-SHA512 校验，通过后才写入 `KeySet` 与 `vault.dpapi`。
- 完整协议约束、超时与错误诊断码见 [add-key-provider/design.md](../openspec/changes/archive/2026-11-29-add-key-provider/design.md)。

## 相关文档

- 全部 31 个已归档小切片与能力域总索引：[openspec/README.md](../openspec/README.md)
- 工程红线、Rust 安全规范与代码审查清单：[AGENTS.md](../AGENTS.md)
- Windows 双形态发布、minisign 密钥与首发脱敏核验指南：[docs/release.md](./release.md)
- 第三方开源组件与 LGPL FFmpeg 随包分发声明：[THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
