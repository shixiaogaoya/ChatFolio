# MemoTrace 架构与技术说明

本文档说明 MemoTrace（社区开源重写版）的分层架构、Rust 核心 crates 职责、密钥获取与验真流程、工作目录布局以及外部 `KeyProvider` 协议概要。各小切片规格与验收标准以 [openspec/README.md](../openspec/README.md) 为准。

## 分层架构

前端基于 React + TypeScript + Vite + Tailwind + shadcn/ui，通过 Tauri IPC 与 `src-tauri` 宿主通信；核心解密、解码与导出逻辑下沉在 `crates/core-*` 纯离线工作区中。

```mermaid
flowchart TD
    UI["src/ 前端界面 (React + TypeScript + Vite + Tailwind + shadcn/ui)"]
    Host["src-tauri/ 桌面宿主 (Tauri v2、updater、ffmpeg sidecar)"]
    UI -->|"Tauri IPC / 自定义媒体协议"| Host

    subgraph crates["crates/ Rust 纯离线核心层与 CLI"]
        Crypto["core-crypto (SQLCipher 4 并行解密、-wal 合并、HMAC、原子落盘)"]
        Key["core-key (KeySet、只读扫描、手填、providers/、vault.dpapi)"]
        Db["core-db (分片库/附属库读取、Zstd/XML 解码、独立 fts.db)"]
        Media["core-media (V1/V2 校验解密、WxAM 拆包降级、SILK 转 WAV)"]
        Export["core-export (file:// 分片 HTML、Markdown、游标 JSON)"]
        Cli["cli (memotrace-cli 探针与自检入口)"]
    end

    Host --> crates
```

## 核心 crate 职责与能力

| crate | 核心职责 | 关键实现与技术边界 | 对应切片 |
| :--- | :--- | :--- | :--- |
| `core-crypto` | 数据库解密与完整性校验 | SQLCipher 4 并行增量解密、基于文件变化与运行期 `-wal` 帧解密合并、`raw_enc_key` 直解与 `passphrase` 双模式兼容、库首页 HMAC-SHA512 校验、`.tmp` 原子落盘 | [add-db-decrypt](../openspec/changes/archive/2026-11-29-add-db-decrypt/proposal.md)、[fix-v42-key](../openspec/changes/archive/2026-11-29-fix-v42-key/proposal.md) |
| `core-key` | 密钥模型与分级获取 | `KeySet` 统一模型（单主密钥 / Per-DB Key / 可选离线 V2 图片密钥兜底）、`PROCESS_VM_READ \| PROCESS_QUERY_INFORMATION` 只读进程内存扫描（含微信 4.1.10+/4.2 `Config.Cipher` 规则表）、手动填 Key、Windows DPAPI 本地加密缓存（`vault.dpapi`）、`providers/*/provider.json` 扩展协议 | [add-key-provider](../openspec/changes/archive/2026-11-29-add-key-provider/proposal.md)、[fix-v42-key](../openspec/changes/archive/2026-11-29-fix-v42-key/proposal.md) |
| `core-db` | 消息分片库读取与检索 | 读取 `contact.db`、`session.db`、`message_*.db`、`media_*.db`（内嵌语音 SILK BLOB）、`head_image.db`（本地头像）与 `hardlink.db`（附件磁盘映射）；Zstd/XML 解码、`Emoji`（仅本地缓存）、`MergedForward`（合并转发递归展开）、红包/转账/通话/位置/小程序只读卡片；独立 `fts.db`（Rust 侧 CJK 单字与英数原词预分词写入 SQLite FTS5，规划中） | [add-message-db](../openspec/changes/archive/2026-11-29-add-message-db/proposal.md) |
| `core-media` | 离线媒体解码与降级 | V1 异或与动态 V2 图片解密（经 `kvcomm` 或离线 `KeySet` 兜底，并先过样本魔数头校验）；WxAM（`wxgf`）拆包交外部裁剪版 LGPL `ffmpeg` 解帧，缺少解码器或原图过期时返回 `FallbackThumbnail` 并标注原因；内嵌 SILK v3 解码器支持内存 BLOB 与文件路径双入口直转 WAV | [add-media-decode](../openspec/changes/archive/2026-11-29-add-media-decode/proposal.md) |
| `core-export` | 多格式离线导出 | 规划中（M3）：单会话、多选批量、全账号及时间区间筛选；纯 `file://` 双击直开 HTML（按月分片或 JSONP `<script>` 分片，媒体按内容哈希去重写入 `assets/`，默认携带图片+语音、可选视频与附件）；Markdown 归档与带 `next_since` 游标的结构化 JSON | 规划中（M3） |
| `cli` | 本地自检与核心探针 | `memotrace-cli` 提供 `doctor`、`decrypt`、`scan-key`、`inspect-db`、`decode-media` 与 `help` 命令，用于协议自检与合成样本验证 | [add-db-decrypt](../openspec/changes/archive/2026-11-29-add-db-decrypt/proposal.md) |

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

## 统一工作目录布局

工作目录与微信 `xwechat_files` 原目录相互隔离，源目录全程只读，所有解密、解码与索引产物统一写入用户指定的工作目录：

```text
workspace/
├── config.json                  # 全局配置（工作目录、当前账号、更新与代理偏好等）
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

- 全部 15 个小切片规划与能力域总索引：[openspec/README.md](../openspec/README.md)
- 工程红线、Rust 安全规范与代码审查清单：[AGENTS.md](../AGENTS.md)
