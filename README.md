<div align="center">

<img src="src-tauri/icons/128x128.png" width="96" alt="MemoTrace">

<h1>MemoTrace</h1>

在 Windows 本地只读备份、浏览与离线导出微信 PC 4.x 聊天记录（社区开源重写版）

[![CI](https://github.com/shixiaogaoya/MemoTrace-dev/actions/workflows/ci.yml/badge.svg)](https://github.com/shixiaogaoya/MemoTrace-dev/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
![Platform: Windows 10/11](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows)
![WeChat PC: 4.x](https://img.shields.io/badge/WeChat%20PC-4.x-07C160)
![Tauri: v2](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![Rust: 1.88+](https://img.shields.io/badge/Rust-1.88%2B-orange?logo=rust)
![Status: M4 Release Candidate](https://img.shields.io/badge/Status-M4%20Release%20Candidate-brightgreen)

[功能](#功能一览) · [工作原理](#工作原理) · [安全承诺](#隐私与安全承诺) · [进度](#开发进度) · [开发](#快速开始开发者) · [发版](#构建与发布说明) · [FAQ](#常见问题-faq) · [贡献](#参与贡献)

</div>

> [!IMPORTANT]
> 本项目已完成 **M0–M4 全部 17 个核心与修复切片代码、离线单测与本地门禁归档**，当前进入公开首发前的真机与 GitHub Actions 打包实测阶段（尚未发布正式公开安装包，各项真机/线上流水线未实测留痕均在对应 OpenSpec `tasks.md` 如实记录）。
>
> 本工具仅限用于本地备份、检索与整理**本人拥有合法权限的本机微信账号数据**，严禁用于他人账号或任何违反法律法规及平台服务条款的用途。
>
> 本仓库基于 `Tauri v2 + Rust + React` 从零重写，聚焦 **Windows 10/11 + 微信 PC 4.x**，与已停更的旧版 Python 原型及外部闭源商业版本无关联。

## 工作原理

```mermaid
flowchart LR
    Src["xwechat_files（只读）"]:::readonly --> Key["密钥获取（内存只读扫描 / 手填 / 外部 Provider）"]
    Key --> Decrypt["解密与 HMAC 校验"]
    Decrypt --> Work["工作目录（db / media-cache / fts.db）"]
    Work --> Out["浏览 · 检索 · 导出（HTML / Markdown / JSON）"]

    classDef readonly fill:#f8fafc,stroke:#16a34a,stroke-width:2px,color:#14532d;
```

## 功能一览

| 能力 | 说明 | 状态 |
| :--- | :--- | :--- |
| 数据库解密与增量刷新 | 本地并行解密 SQLCipher 4 分片库，支持 `-wal` 帧合并、日常一键增量刷新与媒体缓存按需清理 | 已实现（含真机实测留痕） |
| 多账号与离线目录导入 | 识别并切换本机多账号，支持手动指定离线 `xwechat_files` 目录与手填单主/Per-DB/离线 V2 密钥 | 已实现 |
| 三栏浏览与富消息解析 | 虚拟滚动聊天浏览器，支持全部 16 种消息类型、合并转发递归展开、自定义表情与只读卡片 | 已实现（含真机实测留痕） |
| 图片、表情与语音还原 | 支持 V1/V2 图片、微信 4.x AES-128-CBC 表情、WxAM 拆包交内置 LGPL `ffmpeg`（不可解诚实降级缩略图）及内嵌 SILK v3 直转 WAV | 已实现（含真机实测留痕） |
| 本地全文检索 | 独立 `fts.db` + Rust CJK 单字/英数原词预分词 FTS5 索引，支持 1–2 字中文短词查询与游标增量追加 | 已实现（含真机实测留痕） |
| 多格式离线导出 | 支持单/多/全账号与时间范围筛选，导出纯 `file://` 分片 HTML（哈希去重 `assets/`）、Markdown 与增量游标 JSON | 已实现（含真机实测留痕） |
| 双形态打包与签名更新 | 支持 Windows NSIS 安装版、免安装便携版（Portable ZIP）、minisign 验签更新（默认关闭）与代理脱敏 | 已跑通 Actions `dry_run` 与便携隔离实测（待签名首发与 NSIS 真机实测） |

架构分层、各 crate 职责、工作目录结构与外部 `KeyProvider` 协议详见 [docs/architecture.md](./docs/architecture.md)。

## 界面预览

<div align="center">
  <img src="docs/assets/shell-preview.png" width="720" alt="MemoTrace 三栏聊天浏览界面预览">
  <br>
  <sub>三栏聊天浏览与富消息卡片界面预览（纯浏览器合成数据演示模式）。</sub>
</div>

## 隐私与安全承诺

- **核心逻辑完全离线**：`crates/core-*` 核心解密、读取、解码与导出层零网络依赖（由 CI 完整依赖树与源码审计）；仅 `src-tauri` 宿主提供默认关闭的签名更新检查，并强制 minisign 验签与代理凭据脱敏。
- **微信原目录严格只读**：绝不写入、加锁或修改 `xwechat_files` 原目录；安装版默认写入 `%LOCALAPPDATA%\MemoTrace\workspace`，便携版隔离写入程序同目录 `data/` 与 `workspace/`。
- **最小只读权限，绝不注入**：扫描运行中微信进程仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 只读权限，不包含任何远程注入、钩子或调试器代码。
- **凭据本机加密保存**：密钥明文仅驻留内存并受 `zeroize` 擦除，持久化缓存通过 Windows DPAPI 加密；日志与界面仅输出 8 位摘要指纹。
- **构建期合规注入 FFmpeg**：源码仓库零二进制入库，裁剪版 LGPL `ffmpeg` 仅在 CI 构建期按不可变清单下载、校验 `SHA-256` 与 `-buildconf`（拒绝 GPL/nonfree）后随包分发。

完整工程红线与 Rust 安全约束见 [AGENTS.md](./AGENTS.md)。

## 开发进度

```mermaid
flowchart LR
    M0["M0 核心底座"]:::done --> M1["M1 桌面壳层"]:::done --> M2["M2 浏览检索"]:::done --> M3["M3 离线导出"]:::done --> M4["M4 构建更新"]:::doing

    classDef done fill:#dcfce7,stroke:#16a34a,color:#14532d;
    classDef doing fill:#fef9c3,stroke:#ca8a04,color:#713f12;
    classDef todo fill:#f1f5f9,stroke:#64748b,color:#334155;
```

| 阶段 | 核心目标 | 当前状态 |
| :--- | :--- | :--- |
| **M0 核心底座** | 数据库并行解密、分级密钥获取、分片消息读取、离线媒体解码与 CI 门禁 | 6 个切片已归档（`add-db-decrypt`、`fix-v42-key` 含真机未实测留痕） |
| **M1 桌面壳层** | Tauri v2 + React 宿主骨架（[`init-tauri-shell`](./openspec/changes/archive/2026-11-29-init-tauri-shell/proposal.md)）、初始化引导与离线目录导入（[`add-setup-wizard`](./openspec/changes/archive/2026-11-29-add-setup-wizard/proposal.md)） | 2 个切片均已归档（本机窗口实测与 CI 通过） |
| **M2 浏览检索** | 三栏聊天浏览器（[`add-chat-viewer`](./openspec/changes/archive/2026-11-29-add-chat-viewer/proposal.md)）、独立全文检索（[`add-fts-search`](./openspec/changes/archive/2026-11-29-add-fts-search/proposal.md)）、日常一键增量刷新（[`add-sync-manager`](./openspec/changes/archive/2026-11-29-add-sync-manager/proposal.md)）与表情缓存修复（[`fix-emoji-cache`](./openspec/changes/archive/2026-11-29-fix-emoji-cache/proposal.md)） | 4 个切片均已归档（含真机人工验收留痕） |
| **M3 离线导出** | `file://` 分片 HTML 导出（[`add-html-export`](./openspec/changes/archive/2026-11-29-add-html-export/proposal.md)）与 Markdown / 增量游标 JSON 导出（[`add-data-export`](./openspec/changes/archive/2026-11-29-add-data-export/proposal.md)） | 2 个切片均已归档（含桌面人工真机验收留痕） |
| **M4 构建更新** | CI 不可变 LGPL `ffmpeg` sidecar（[`add-ffmpeg-ci`](./openspec/changes/archive/2026-11-30-add-ffmpeg-ci/proposal.md)）、minisign 签名自动更新（[`add-auto-updater`](./openspec/changes/archive/2026-11-30-add-auto-updater/proposal.md)）与 NSIS / Portable ZIP 双形态打包核验（[`add-release-bundle`](./openspec/changes/archive/2026-11-30-add-release-bundle/proposal.md)） | 3 个切片均已归档（含 Actions / 真机实测留痕） |

全部 17 个小切片规格、能力域边界与验收任务统一维护在 [openspec/README.md](./openspec/README.md)。

## 快速开始（开发者）

环境要求：Windows 10/11 x64、Rust（`x86_64-pc-windows-msvc`，MSRV `1.88`）、Visual Studio 2022 MSVC Build Tools + Windows SDK、Node.js 20+、Python 3.11+。

```powershell
git clone https://github.com/shixiaogaoya/MemoTrace-dev.git
cd MemoTrace-dev
npm install
npm run tauri dev
```

也可直接运行核心 CLI 探针查看各核心模块状态与可用命令：

```powershell
cargo run -p memotrace-cli -- doctor
cargo run -p memotrace-cli -- --help
```

- `doctor`：输出核心 crate 协议基线、红线状态与能力就绪汇总
- `decrypt`：SQLCipher 4 并行增量解密与 `-wal` 帧合并
- `scan-key`：只读内存扫描、手动导入、外部 `KeyProvider` 与 DPAPI 保险库自检
- `inspect-db`：多账号只读探测、数据库巡检与合成账号演示
- `decode-media`：V1/V2 图片与表情解密、WxAM 拆包降级、SILK v3 转 WAV 与缓存统计清理
- `export`：离线分片 HTML（含 `demo-html`）、Markdown 与增量游标 JSON 导出

完整检查命令（`clippy`、`test`、红线审计与 OpenSpec 校验）见 [CONTRIBUTING.md](./CONTRIBUTING.md)。

## 构建与发布说明

- Windows NSIS 安装版与免安装 Portable ZIP 由 [.github/workflows/release.yml](./.github/workflows/release.yml) 在 CI 中自动拉取校验 LGPL `ffmpeg`、构建签名、组装并执行 `verify_release_bundle.py` 脱敏与哈希门禁后创建 Draft Release。
- 维护者生成 minisign 密钥、配置 GitHub Secrets、执行 `dry_run` 演练与正式发版核验清单详见 [docs/release.md](./docs/release.md)。

## 项目结构

```text
MemoTrace-dev/
├── crates/
│   ├── core-crypto/   # SQLCipher 4 并行解密、-wal 合并、HMAC 校验与原子落盘
│   ├── core-key/      # KeySet、只读扫 Key、手填、providers/ 协议与 DPAPI 缓存
│   ├── core-db/       # 分片/附属库读取、Zstd/XML 解码、卡片解析与 fts.db 检索
│   ├── core-media/    # V1/V2 图片与 4.x 表情解密、WxAM 拆包降级与 SILK v3 转 WAV
│   ├── core-export/   # 离线分片 HTML、Markdown 与游标 JSON 导出
│   └── cli/           # memotrace-cli 探针与环境自检入口
├── src-tauri/         # Tauri v2 桌面宿主、便携模式隔离、sidecar 解析与签名更新
├── src/               # React + TypeScript + Vite + Tailwind + shadcn/ui 前端
├── openspec/          # OpenSpec 需求规格基线与小切片变更索引
├── scripts/ci/        # 红线审计、LGPL FFmpeg 获取、双形态打包与脱敏核验脚本
└── docs/              # 架构文档、发版指南与预览资源
```

## 常见问题 (FAQ)

<details>
<summary>现在能直接下载安装包使用吗？</summary>

M0–M4 功能代码与发布流水线均已合入主线，并已在 GitHub Actions `windows-latest` 跑通 `Release Windows` 无签名演练构建（含内置 LGPL FFmpeg sidecar、NSIS 与 Portable ZIP 打包及便携隔离实测）；待完成真机微信 4.x 端到端验收与 minisign 签名发版后，即可公开首个 Release。开发者可从源码运行 `npm run tauri dev`，或拉取演练构建产物进行实机测试。

</details>

<details>
<summary>支持哪些微信版本？</summary>

本项目聚焦 Windows 10/11 下的微信 PC 4.x；其中针对 4.1.10+/4.2 的密钥扫描规则与 4.x 自定义表情目录已按现有资料实现并完成合成单测，部分路径保留真机实测留痕。微信 3.x 及更早版本不在本项目支持范围内。

</details>

<details>
<summary>会修改或损坏我的微信本地数据吗？</summary>

不会主动写入原数据。程序对微信 `xwechat_files` 原目录全程只读，解密和解码产物统一隔离输出到独立工作目录（便携版隔离在程序同目录 `data/` 与 `workspace/`）；解密写库采用临时文件校验后原子替换，异常中断不会覆盖已有可用副本。

</details>

<details>
<summary>会联网上传我的聊天记录或密钥吗？</summary>

核心库层（`crates/core-*`）在编译与 CI 审计层面严禁引入任何网络请求代码，不会联网访问微信 CDN 或任何第三方服务；仅 `src-tauri` 桌面外壳提供默认关闭的签名更新检查，仅在用户授权时访问配置端点并强制 minisign 验签。

</details>

<details>
<summary>读取内存密钥安全吗？会影响微信账号吗？</summary>

只读内存扫描仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 权限，不写入进程内存、不注入模块也不挂载调试器，还支持手填密钥或外部 Provider；不过对于任何第三方平台风控或账号策略变化，本工具均无法给出绝对保证，请优先配合独立备份目录使用。

</details>

<details>
<summary>它和旧版 MemoTrace / WeChatMsg 是什么关系？</summary>

本项目基于 `Tauri v2 + Rust + React` 从零重写，与已停更的旧版 Python 原型及外部闭源商业版本没有代码或运营关联，仅在此向原项目 `LC044/WeChatMsg`（SiYuan）及社区公开的微信 4.x 格式研究致谢。

</details>

## 参与贡献

欢迎提交 Issue 或 Pull Request 改进功能、文档或测试用例。动手前请阅读 [CONTRIBUTING.md](./CONTRIBUTING.md)，了解 OpenSpec 小切片流程、合成样本规范与本地检查清单。

## 致谢与许可

- 本项目基于 [MIT License](./LICENSE) 开源；致谢原项目 `LC044/WeChatMsg`（SiYuan）及社区公开的微信 4.x 存储格式研究，第三方组件与随包 LGPL FFmpeg 声明见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) 与 [NOTICE.md](./NOTICE.md)。
- 请勿将本工具用于未获授权的他人数据，由此产生的一切法律与合规责任由使用者自行承担。
