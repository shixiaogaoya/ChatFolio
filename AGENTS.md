# AGENTS.md

本项目是 **MemoTrace（社区开源重写版）**，目标是在 Windows 10/11 下本地只读备份、浏览并离线导出微信 PC 4.x 聊天记录。

## 规范入口（OpenSpec）

- 所有能力域与小切片清单以 [openspec/README.md](./openspec/README.md) 为总索引。
- 变更目录按小切片拆分，严格遵循 `<init|add|fix|refactor>-<1~2词>` 命名规则（例如 `add-db-decrypt`、`add-key-provider`、`init-tauri-shell`、`fix-wxam-header`）。
- 所有 OpenSpec 文档标题与正文一律使用精简中文（`spec.md` 仅保留 OpenSpec 校验必需的结构关键字）。
- 编写或修改代码前，先核对对应变更目录中的 `proposal.md`、`design.md`、`tasks.md` 与 `specs/<capability>/spec.md`，并在切片验收后及时归档。

## 工程分层

```text
crates/
├── core-crypto   # SQLCipher 4 并行增量解密、PBKDF2/HMAC 校验、原子落盘
├── core-key      # 只读扫描、手动导入、providers/ 本地 CLI 协议、DPAPI 缓存
├── core-db       # 微信 4.x 分片数据库读取、Zstd/XML 解码、FTS5 搜索索引
├── core-media    # V1/动态V2 图片解密、WxAM 拆包交 ffmpeg、内嵌 SILK→WAV
├── core-export   # HTML 离线目录 / Markdown / 游标 JSON 导出
└── cli           # 轻量 CLI 探针与自检入口（memotrace-cli）
src-tauri/        # （init-tauri-shell 引入）Tauri v2 宿主、updater 与 ffmpeg sidecar
src/              # （init-tauri-shell 引入）React + TypeScript + Vite + Tailwind + shadcn/ui
```

## 五条不可妥协红线

1. **核心层零联网**：`crates/core-*` 严禁引入任何 HTTP 客户端或外连代码；仅 `src-tauri` 允许集成 `tauri-plugin-updater` 做签名检查更新。
2. **源数据严格只读**：严禁写入、加锁或修改微信 `xwechat_files` 原目录；所有解密与解码产物统一写入用户指定的工作目录。
3. **最小只读权限与零注入**：扫描微信进程内存仅允许申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`，严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码进入主仓库。
4. **严禁真隐私与大二进制入库**：禁止向 Git 提交真实 `wxid`、密钥、`kvcomm` 统计文件、真实 `.db`/`.dat` 或 `ffmpeg.exe` 等大体积二进制；测试一律使用代码合成样本。
5. **FFmpeg 注入边界**：裁剪版 LGPL `ffmpeg` 仅在 CI 构建阶段下载并校验 SHA256 后随包分发，不得手工提交进源码树。

## 常用验证命令

```powershell
# OpenSpec 规范严格校验
npx --yes @fission-ai/openspec validate --all --strict --no-interactive

# Rust 代码静态检查、单测与 CLI 自检
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p memotrace-cli -- doctor
```
