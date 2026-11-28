# MemoTrace（社区开源重写版）

> **声明**：本项目是基于 `Tauri v2 + Rust + React` 从零重写的社区开源版本，聚焦 **Windows 10/11 + 微信 PC 4.x** 本地聊天记录备份、浏览与离线导出，与已停更的旧版 Python 原型及外部闭源商业版本无任何关联。

## 核心特性（规划中）

- **纯本地优先**：核心解密、数据库读取、媒体解码与导出完全离线运行，仅更新模块在用户允许时连接 GitHub Releases 并做 minisign 验签。
- **源数据只读**：不修改 `xwechat_files` 原始数据，支持基于文件大小与修改时间的增量刷新。
- **分级密钥获取**：默认只读内存扫描 + 当场 HMAC-SHA512 校验；支持手动填 Key 及 `providers/` 本地外部 CLI 扩展协议；主仓库不含注入或调试器代码。
- **全媒体还原**：支持旧版异或图片与动态 V2 容器离线解密、WxAM 原图拆包解码（无解码器时自动降级展示缩略图并标注原因）、SILK 语音转 WAV 播放。
- **轻量单包与自动更新**：Rust 原生多线程引擎 + React 虚拟滚动界面，CI 自动打包 NSIS 安装版与便携版。

## 项目路线与规范文档

全部能力域规格、小切片命名规则与任务清单统一维护在 [openspec/README.md](./openspec/README.md)。

| 阶段 | 小切片目录 | 当前重点 |
| :--- | :--- | :--- |
| M0 核心底座 | `add-db-decrypt` / `add-key-provider` / `add-message-db` / `add-media-decode` | SQLCipher 4 增量解密、只读扫 Key、分片库读取与 V1/V2/WxAM/SILK 媒体解码 |
| M1 桌面壳层 | `init-tauri-shell` / `add-setup-wizard` | Tauri v2 壳层、DPAPI 保险库与 4 步引导式初始化 |
| M2 浏览检索 | `add-chat-viewer` / `add-fts-search` | 三栏聊天浏览器、虚拟滚动、媒体懒加载与 FTS5 全文搜索 |
| M3 离线导出 | `add-html-export` / `add-data-export` | 离线 HTML 资源目录、Markdown 与增量游标 JSON 导出 |
| M4 构建更新 | `add-ffmpeg-ci` / `add-auto-updater` | CI 构建期注入 LGPL `ffmpeg`、minisign 签名自动更新与公开首发 |

## 本地开发环境验证

要求：Windows 10/11 x64、Rust（`x86_64-pc-windows-msvc`）、Visual Studio 2022 MSVC Build Tools + Windows SDK、Node.js 20+。

```powershell
# 运行静态检查与单元测试
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 运行核心协议与环境自检 CLI
cargo run -p memotrace-cli -- doctor

# 验证 OpenSpec 规范
npx --yes @fission-ai/openspec validate --all --strict --no-interactive
```

## 开源致谢与免责声明

- 本项目以 [MIT License](./LICENSE) 开源，致谢原项目 `LC044/WeChatMsg`（SiYuan）及社区公开的微信 4.x 存储格式研究；第三方依赖说明见 [NOTICE.md](./NOTICE.md)。
- 本工具仅限用于备份与整理**本人拥有合法权限的本机微信账号数据**，不得用于他人账号或任何违反法律法规与平台服务条款的场景。
