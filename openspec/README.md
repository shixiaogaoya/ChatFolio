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

> 说明：6-crate Cargo Workspace 与 M0–M4 全部 17 个规划/修复切片均已完成本地门禁验收并归档至 `openspec/specs/`（其中需真实微信 4.x 真机环境或真实 GitHub Actions 打包发布的验收项均在各自归档 `tasks.md` 中如实保留 `[ ]` 留痕）。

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
| `exporter` | 离线归档导出 | `crates/core-export` | 单/多选/全账号与时间区间导出：`file://` 按月/JSONP 分片 HTML（哈希去重 `assets/` 与媒体开关）、Markdown 归档、游标 JSON |
| `updater` | 签名检查与发布 | `src-tauri` | 基于 `tauri-plugin-updater` 的 GitHub Releases 检查、minisign 验签、代理/开关控制，以及 NSIS / Portable ZIP 发布核验 |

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
