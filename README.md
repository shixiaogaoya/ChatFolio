# MemoTrace（社区开源重写版）

> [!IMPORTANT]
> 本项目当前处于 **M0 核心底座研发期，尚未发布成品安装包**。
>
> 本仓库基于 `Tauri v2 + Rust + React` 从零重写，聚焦 **Windows 10/11 + 微信 PC 4.x** 本地聊天记录备份、浏览与离线导出，与已停更的旧版 Python 原型及外部闭源商业版本无关联。

## 核心特性（V1 目标）

- **纯本地优先与源数据只读**：核心解密、数据库读取、媒体解码、全文检索与离线导出全部在本地执行；严格只读访问 `xwechat_files` 原目录，所有产物写入用户指定工作目录，支持基于文件变化与运行期 `-wal` 帧解密合并的增量刷新及原子落盘。仅桌面端更新模块在用户允许时连接 GitHub Releases 并做 minisign 验签。
- **本机多账号与离线目录双支持**：支持本机多微信账号识别与切换，同时支持手动指定离线拷贝的 `xwechat_files` 目录并配合手填密钥导入。
- **统一密钥模型 `KeySet` 与分级获取**：兼容单主密钥与按库独立密钥映射（Per-DB Key），支持可选保存或手填离线 V2 图片密钥兜底。支持最小权限只读内存扫描、手动填 Key、Windows DPAPI 本地加密缓存（`vault.dpapi`）以及 `providers/*/provider.json` 本地外部 CLI 协议，且所有路径均须通过库首页 HMAC-SHA512 验真。
- **分片库读取与本地富消息解析**：读取 `contact.db`、`session.db`、`message_*.db`、`media_*.db`（内嵌语音 SILK BLOB）、`head_image.db`（本地头像）与 `hardlink.db`（附件磁盘映射）；支持 Zstd/XML 解码、`Emoji`（仅本地缓存）、`MergedForward`（合并转发递归展开）以及红包、转账、通话、位置、小程序只读卡片，严禁联网请求微信 CDN。
- **离线媒体还原与诚实降级**：支持 V1 异或与动态 V2 图片解密（经 `kvcomm` 或离线 `KeySet` 兜底，并先过样本魔数头校验）；WxAM（`wxgf`）拆包交由外部裁剪版 LGPL `ffmpeg` 解帧，缺少解码器或本地原图过期时降级返回缩略图并标注原因；内嵌 SILK v3 解码器支持内存 BLOB 与文件路径双入口直转 WAV。
- **预分词全文检索与多格式导出**：基于独立 `fts.db`，在 Rust 侧执行轻量 CJK 单字与英数原词预分词写入 SQLite FTS5，支持 1–2 字短词查询与游标增量追加。导出支持单会话、多选批量、全账号及时间区间筛选：HTML 支持纯 `file://` 双击直开（按月分片或 JSONP `<script>` 分片），媒体按内容哈希去重写入 `assets/` 并提供“默认携带图片+语音 / 可选附带视频与附件”开关；同时支持 Markdown 归档与增量游标 JSON。
- **桌面壳层与交付形态**：前端采用 React + TypeScript + Vite + Tailwind + shadcn/ui，计划通过 CI 产出 Windows NSIS 安装版与免安装便携版（Portable ZIP）。

## 五条不可妥协红线

1. **核心层零联网**：`crates/core-*` 严禁引入任何 HTTP 客户端或外连代码，严禁联网拉取微信 CDN 资源；仅 `src-tauri` 允许在用户授权下集成 `tauri-plugin-updater` 做签名检查更新。
2. **源数据严格只读**：严禁写入、加锁或修改微信 `xwechat_files` 原目录；所有解密数据库、解码媒体与索引产物统一写入工作目录。
3. **最小只读权限与零注入**：扫描微信进程内存仅允许申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`，严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码进入主仓库。
4. **严禁真隐私与大二进制入库**：禁止向 Git 提交真实 `wxid`、密钥、`kvcomm` 统计文件、真实 `.db`/`.dat` 或 `ffmpeg.exe` 等大体积二进制；测试一律使用代码合成样本。
5. **FFmpeg 注入边界**：裁剪版 LGPL `ffmpeg` 仅在 CI 构建阶段下载并校验 SHA256 后随包分发，不得手工提交进源码树。

## 工程分层与工作目录布局

### 工程分层架构

```text
+-----------------------------------------------------------------------+
|  src/               React + TypeScript + Vite + Tailwind + shadcn/ui   |
|                     (init-tauri-shell 引入：引导向导、浏览、检索、导出 UI) |
+-----------------------------------------------------------------------+
                                   | Tauri IPC / 自定义媒体协议
                                   v
+-----------------------------------------------------------------------+
|  src-tauri/         Tauri v2 宿主、tauri-plugin-updater、ffmpeg sidecar |
+-----------------------------------------------------------------------+
                                   |
                                   v
+-----------------------------------------------------------------------+
|  crates/ (Rust Workspace，纯离线核心层 + CLI 探针)                    |
|  ├── core-crypto   SQLCipher 4 并行增量解密、-wal 帧合并、HMAC、原子落盘 |
|  ├── core-key      KeySet、只读扫描、手填、providers/ 协议、vault.dpapi   |
|  ├── core-db       分片库与附属库读取、Zstd/XML/卡片解码、独立 fts.db 检索  |
|  ├── core-media    V1/动态 V2 校验解密、WxAM 拆包降级、SILK v3 双入口转 WAV |
|  ├── core-export   file:// 分片 HTML (去重 assets/)、Markdown、游标 JSON  |
|  └── cli           memotrace-cli 探针与环境自检入口                     |
+-----------------------------------------------------------------------+
```

### 统一工作目录布局

工作目录与微信 `xwechat_files` 原目录相互隔离，按以下结构持久化：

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
- 完整协议约束、超时与错误诊断码见 [add-key-provider/design.md](./openspec/changes/archive/2026-11-29-add-key-provider/design.md)。

## 项目路线图（M0–M4）

全部 15 个小切片规格、能力域边界与验收任务统一维护在 [openspec/README.md](./openspec/README.md)。

| 阶段 | 小切片 | 核心目标 | 当前状态 |
| :--- | :--- | :--- | :--- |
| **M0 核心底座** | [`add-db-decrypt`](./openspec/changes/archive/2026-11-29-add-db-decrypt/proposal.md) | SQLCipher 4 并行增量解密、`-wal` 帧合并与原子落盘 | 已归档（含未实测留痕） |
| | [`add-key-provider`](./openspec/changes/archive/2026-11-29-add-key-provider/proposal.md) | `KeySet`、只读扫 Key、手填、DPAPI 缓存与 `providers/` 协议 | 已归档 |
| | [`add-message-db`](./openspec/changes/archive/2026-11-29-add-message-db/proposal.md) | 分片库与附属库读取、Zstd/XML 解码、扩展消息卡片与游标接口 | 已归档 |
| | [`add-media-decode`](./openspec/changes/archive/2026-11-29-add-media-decode/proposal.md) | V1/动态 V2 校验解密、WxAM 拆包降级与内存/文件 SILK→WAV | 已归档 |
| | [`fix-v42-key`](./openspec/changes/archive/2026-11-29-fix-v42-key/proposal.md) | `raw_enc_key` 双模式直解与微信 4.1.10+/4.2 `Config.Cipher` 只读扫描 | 已归档（含未实测留痕） |
| | [`init-ci`](./openspec/changes/archive/2026-11-29-init-ci/proposal.md) | OpenSpec 严格校验、`clippy`/`test`、`core-*` 零网络审计与隐私/大二进制门禁 | 已归档 |
| **M1 桌面壳层** | [`init-tauri-shell`](./openspec/changes/init-tauri-shell/proposal.md) | 初始化 Tauri v2 + React / Vite / Tailwind / shadcn/ui 宿主工程 | 进行中 |
| | `add-setup-wizard` | 初始化引导、本机多账号切换、离线目录+手填密钥导入与诊断提示 | 规划中 |
| **M2 浏览检索** | `add-chat-viewer` | 三栏聊天浏览器、虚拟滚动、合并转发/卡片展示与媒体懒加载 | 规划中 |
| | `add-fts-search` | 独立 `fts.db` + CJK 单字/英数预分词 FTS5 全文搜索与结果跳转 | 规划中 |
| | `add-sync-manager` | 日常一键增量刷新（含 `-wal` 合并）与媒体缓存统计/清理 | 规划中 |
| **M3 离线导出** | `add-html-export` | 纯 `file://` 按月/JSONP 分片 HTML、去重 `assets/` 与媒体携带开关 | 规划中 |
| | `add-data-export` | 单/多选/全账号与时间区间筛选的 Markdown 与游标 JSON 导出 | 规划中 |
| **M4 构建更新** | `add-ffmpeg-ci` | CI 下载校验 LGPL 裁剪版 `ffmpeg` 并打包为 Tauri sidecar | 规划中 |
| | `add-auto-updater` | `tauri-plugin-updater` 检查、minisign 验签、代理与更新开关 | 规划中 |
| | `add-release-bundle` | Windows NSIS 安装版 + Portable ZIP 便携版打包与首发脱敏核验 | 规划中 |

## Windows 本地开发环境与验证命令

环境要求：Windows 10/11 x64、Rust（`x86_64-pc-windows-msvc`，MSRV `1.88`）、Visual Studio 2022 MSVC Build Tools + Windows SDK、Node.js 20+。

```powershell
# 运行 Rust 工作区静态检查与合成样本单元测试
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 运行核心协议与环境自检 CLI 探针
cargo run -p memotrace-cli -- doctor

# 严格校验 OpenSpec 全部变更与规范
npx --yes @fission-ai/openspec validate --all --strict --no-interactive
```

## 开源致谢与合规免责声明

- 本项目基于 [MIT License](./LICENSE) 开源；致谢原项目 `LC044/WeChatMsg`（SiYuan）及社区公开的微信 4.x 存储格式研究，第三方组件与随包分发声明见 [NOTICE.md](./NOTICE.md)。
- 本工具仅限用于本地备份、检索与整理**本人拥有合法权限的本机微信账号数据**，严禁用于他人账号或任何违反法律法规及平台服务条款的用途。
