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
![Status: M1 in progress](https://img.shields.io/badge/Status-M1%20in%20progress-yellow)

[功能](#功能一览) · [工作原理](#工作原理) · [安全承诺](#隐私与安全承诺) · [进度](#开发进度) · [开发](#快速开始开发者) · [FAQ](#常见问题-faq) · [贡献](#参与贡献)

</div>

> [!IMPORTANT]
> 本项目当前处于 **M1 桌面壳层研发期，尚未发布成品安装包**；本工具仅限用于本地备份、检索与整理**本人拥有合法权限的本机微信账号数据**，严禁用于他人账号或任何违反法律法规及平台服务条款的用途。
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
| 数据库解密与增量刷新 | 在本地解密微信分片数据库，并支持按文件变化与运行期日志合并增量同步 | 核心库已实现（增量刷新界面为规划中 M2） |
| 多账号与离线目录导入 | 识别并切换本机多个微信账号，也支持导入离线拷贝的数据目录与手填密钥 | 核心库已实现（界面规划中） |
| 消息与富消息解析 | 读取联系人、会话与消息记录，还原合并转发、表情及红包/转账/位置等只读卡片 | 已实现 |
| 图片、动图与语音还原 | 本地解码加密图片与动图（不可解时降级为缩略图），并将语音直接转为通用 WAV | 已实现 |
| 本地全文检索 | 建立独立本地检索索引，支持中文短词与英文关键词快速查询 | 规划中 |
| 多格式离线导出 | 按会话或时间范围导出可双击直开的独立网页、Markdown 或结构化 JSON | 规划中 |
| 安装包与自动更新 | 提供 Windows 安装版与免安装便携版，并在用户授权下检查签名更新 | 规划中 |

架构分层、各 crate 职责、工作目录结构与外部 `KeyProvider` 协议详见 [docs/architecture.md](./docs/architecture.md)。

## 界面预览

<div align="center">
  <img src="docs/assets/shell-preview.png" width="720" alt="MemoTrace M1 早期壳层预览">
  <br>
  <sub>M1 早期壳层预览（纯浏览器只读演示模式），非最终界面。</sub>
</div>

## 隐私与安全承诺

- **核心逻辑完全离线**：核心解密、读取、解码与导出层零网络依赖（由 CI 自动审计）；仅未来桌面更新模块会在用户明确授权时访问 GitHub Releases 并校验数字签名。
- **微信原目录严格只读**：绝不写入、加锁或修改 `xwechat_files` 原目录；所有解密数据库、媒体缓存与索引均写入独立工作目录。
- **最小只读权限，绝不注入**：扫描运行中微信进程仅申请只读内存权限，不包含任何远程注入、钩子或调试器代码。
- **凭据本机加密保存**：密钥明文仅驻留内存，持久化缓存通过 Windows DPAPI 加密；日志与界面仅输出 8 位摘要指纹。

完整工程红线与 Rust 安全约束见 [AGENTS.md](./AGENTS.md)。

## 开发进度

```mermaid
flowchart LR
    M0["M0 核心底座"]:::done --> M1["M1 桌面壳层"]:::done --> M2["M2 浏览检索"]:::done --> M3["M3 离线导出"]:::done --> M4["M4 构建更新"]:::todo

    classDef done fill:#dcfce7,stroke:#16a34a,color:#14532d;
    classDef doing fill:#fef9c3,stroke:#ca8a04,color:#713f12;
    classDef todo fill:#f1f5f9,stroke:#64748b,color:#334155;
```

| 阶段 | 核心目标 | 当前状态 |
| :--- | :--- | :--- |
| **M0 核心底座** | 数据库并行解密、分级密钥获取、分片消息读取、离线媒体解码与 CI 门禁 | 6 个切片已归档（`add-db-decrypt`、`fix-v42-key` 含未实测留痕） |
| **M1 桌面壳层** | Tauri v2 + React 宿主骨架（[`init-tauri-shell`](./openspec/changes/archive/2026-11-29-init-tauri-shell/proposal.md)）、初始化引导与离线目录导入（[`add-setup-wizard`](./openspec/changes/archive/2026-11-29-add-setup-wizard/proposal.md)） | 2 个切片均已归档（本机窗口实测与 CI 通过） |
| **M2 浏览检索** | 三栏聊天浏览器（[`add-chat-viewer`](./openspec/changes/archive/2026-11-29-add-chat-viewer/proposal.md)）、独立全文检索（[`add-fts-search`](./openspec/changes/archive/2026-11-29-add-fts-search/proposal.md)）、日常一键增量刷新（[`add-sync-manager`](./openspec/changes/archive/2026-11-29-add-sync-manager/proposal.md)）与表情缓存兼容修复（[`fix-emoji-cache`](./openspec/changes/archive/2026-11-29-fix-emoji-cache/proposal.md)） | 4 个切片均已归档（均含 6.2 桌面人工实测留痕） |
| **M3 离线导出** | `file://` 分片 HTML 导出（媒体去重，[`add-html-export`](./openspec/changes/archive/2026-11-29-add-html-export/proposal.md)）与 Markdown / 增量游标 JSON 导出（[`add-data-export`](./openspec/changes/archive/2026-11-29-add-data-export/proposal.md)） | `add-html-export` 与 `add-data-export` 均已归档（均含 `6.2` 桌面人工真机验收留痕） |
| **M4 构建更新** | CI 集成裁剪版 LGPL `ffmpeg`、签名自动更新与 Windows 安装包/便携版打包 | 规划中 |

全部 15 个小切片规格、能力域边界与验收任务统一维护在 [openspec/README.md](./openspec/README.md)。

## 快速开始（开发者）

环境要求：Windows 10/11 x64、Rust（`x86_64-pc-windows-msvc`，MSRV `1.88`）、Visual Studio 2022 MSVC Build Tools + Windows SDK、Node.js 20+。

```powershell
git clone https://github.com/shixiaogaoya/MemoTrace-dev.git
cd MemoTrace-dev
npm install
npm run tauri dev
```

也可直接运行核心 CLI 探针查看 M0 模块状态与可用命令：

```powershell
cargo run -p memotrace-cli -- doctor
cargo run -p memotrace-cli -- --help
```

- `doctor`：输出核心 crate 协议基线、红线状态与 M0 能力就绪汇总
- `decrypt`：SQLCipher 4 并行增量解密与 `-wal` 帧合并
- `scan-key`：只读内存扫描、手动导入、外部 `KeyProvider` 与 DPAPI 保险库自检
- `inspect-db`：多账号只读探测、数据库巡检与合成账号演示
- `decode-media`：V1/V2 图片解密、WxAM 拆包降级与 SILK v3 转 WAV

完整检查命令（`clippy`、`test`、红线审计与 OpenSpec 校验）见 [CONTRIBUTING.md](./CONTRIBUTING.md)。

## 项目结构

```text
MemoTrace-dev/
├── crates/
│   ├── core-crypto/   # SQLCipher 4 并行解密、-wal 合并、HMAC 校验与原子落盘
│   ├── core-key/      # KeySet、只读扫 Key、手填、providers/ 协议与 DPAPI 缓存
│   ├── core-db/       # 分片/附属库读取、Zstd/XML 解码、卡片解析与 fts.db
│   ├── core-media/    # V1/V2 图片解密、WxAM 拆包降级与 SILK v3 转 WAV
│   ├── core-export/   # 离线分片 HTML、Markdown 与游标 JSON 导出（M3）
│   └── cli/           # memotrace-cli 探针与环境自检入口
├── src-tauri/         # Tauri v2 桌面宿主与本地配置持久化
├── src/               # React + TypeScript + Vite + Tailwind + shadcn/ui 前端
├── openspec/          # OpenSpec 需求规格基线与小切片变更索引
├── scripts/ci/        # 零联网审计、隐私/大二进制门禁与 CI 脚本单测
└── docs/              # 架构文档与预览资源
```

## 常见问题 (FAQ)

<details>
<summary>现在能直接下载使用吗？</summary>

暂时不能。项目当前处于 M1 桌面壳层研发期，还没有打包发布安装包或便携版；开发者可通过源码构建并运行 `memotrace-cli` 探针或 `npm run tauri dev` 体验早期壳层。

</details>

<details>
<summary>支持哪些微信版本？</summary>

本项目聚焦 Windows 10/11 下的微信 PC 4.x；其中针对 4.1.10+/4.2 的密钥扫描规则已按现有资料实现，但部分路径仍带有真机未实测留痕，后续会继续验证。微信 3.x 及更早版本不在本项目支持范围内。

</details>

<details>
<summary>会修改或损坏我的微信本地数据吗？</summary>

不会主动写入原数据。程序对微信 `xwechat_files` 原目录全程只读，解密和解码产物统一隔离输出到你指定的工作目录；解密写库采用临时文件校验后原子替换，异常中断不会覆盖已有可用副本。

</details>

<details>
<summary>会联网上传我的聊天记录或密钥吗？</summary>

核心库层（`crates/core-*`）在编译与 CI 审计层面严禁引入任何网络请求代码，不会联网访问微信 CDN 或任何第三方服务；未来仅桌面外壳的更新检查功能会在用户授权下访问 GitHub Releases。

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

- 本项目基于 [MIT License](./LICENSE) 开源；致谢原项目 `LC044/WeChatMsg`（SiYuan）及社区公开的微信 4.x 存储格式研究，第三方组件与随包分发声明见 [NOTICE.md](./NOTICE.md)。
- 请勿将本工具用于未获授权的他人数据，由此产生的一切法律与合规责任由使用者自行承担。
