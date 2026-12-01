# AGENTS.md

本项目是 **ChatFolio（社区开源重写版）**，目标是在 Windows 10/11 下本地只读备份、浏览并离线导出微信 PC 4.x 聊天记录。

## 规范入口（OpenSpec）

- 所有能力域与小切片清单以 [openspec/README.md](./openspec/README.md) 为总索引。
- 变更目录按小切片拆分，严格遵循 `<init|add|fix|refactor>-<1~2词>` 命名规则（例如 `add-db-decrypt`、`add-key-provider`、`init-tauri-shell`、`fix-wxam-header`）。
- 所有 OpenSpec 文档标题与正文一律使用精简中文（`spec.md` 仅保留 OpenSpec 校验必需的结构关键字）。
- 编写或修改代码前，先核对对应变更目录中的 `proposal.md`、`design.md`、`tasks.md` 与 `specs/<capability>/spec.md`，并在切片验收后及时归档。

## 工程分层

```text
crates/
├── core-crypto   # SQLCipher 4 并行增量解密、-wal 帧解密合并、PBKDF2/HMAC 校验、原子落盘
├── core-key      # KeySet（单主/Per-DB/离线 V2 兜底）、只读扫描、手填、providers/ JSON 协议、vault.dpapi
├── core-db       # contact/session/message_*/media_*/head_image/hardlink 读取、Zstd/XML/卡片解码、独立 fts.db 检索
├── core-media    # V1/动态 V2 校验解密、WxAM(wxgf) 拆包交 ffmpeg 与缩略图降级、内嵌 SILK v3 双入口转 WAV
├── core-export   # file:// 分片 HTML（哈希去重 assets/ 与媒体开关）/ Markdown / 游标 JSON 导出
└── cli           # 轻量 CLI 探针与自检入口（chatfolio-cli）
src-tauri/        # （init-tauri-shell 引入）Tauri v2 宿主、updater 与 ffmpeg sidecar
src/              # （init-tauri-shell 引入）React + TypeScript + Vite + Tailwind + shadcn/ui
```

## 统一工作目录布局

- `workspace/config.json`：全局配置；`workspace/providers/`：外部 `KeyProvider` 扩展（`providers/*/provider.json`，`stdin`/`stdout` JSON，禁命令行传密钥）。
- `workspace/accounts/<account_id>/`：按账号隔离存放 `db/`、`media-cache/`、`fts.db`、`vault.dpapi` 与 `manifest.json`。
- V1 同时支持“本机多账号切换”与“手动指定离线 `xwechat_files` 目录 + 手填密钥导入”。

## 五条不可妥协红线

1. **核心层零联网**：`crates/core-*` 严禁引入任何 HTTP 客户端或外连代码；仅 `src-tauri` 允许集成默认关闭的 `tauri-plugin-updater` 做签名检查更新，以及在用户显式启用并经强制脱敏预览确认后请求本机推理服务（Ollama / LM Studio）或自填 BYOK 云端 API。
2. **源数据严格只读**：严禁写入、加锁或修改微信 `xwechat_files` 原目录；所有解密与解码产物统一写入用户指定的工作目录。
3. **最小只读权限与零注入**：扫描微信进程内存仅允许申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`，严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码进入主仓库。
4. **严禁真隐私与大二进制入库**：禁止向 Git 提交真实 `wxid`、密钥、`kvcomm` 统计文件、真实 `.db`/`.dat` 或 `ffmpeg.exe` 等大体积二进制；测试一律使用代码合成样本。
5. **FFmpeg 注入边界**：裁剪版 LGPL `ffmpeg` 仅在 CI 构建阶段下载并校验 SHA256 后随包分发，不得手工提交进源码树。

## 发布说明规范

- 发版时在 `docs/release-notes/<tag>.md` 面向最终用户撰写简明中文说明：正文控制为 **3–5 条一句话要点**（例如功能大类归纳），不展开内部文件名、错误码、协议字段或测试细节。
- 不在发布说明正文中重复“下载、校验、开源许可与使用边界”等固定套话（相关说明已由包内 `LICENSE` / `THIRD_PARTY_NOTICES.md` 与 `README.md` 覆盖）；[scripts/ci/generate_release_notes.py](./scripts/ci/generate_release_notes.py) 仅自动附带 `Full Changelog`（预发布时附加预发布提示）。

## 常用验证命令

```powershell
# OpenSpec 规范严格校验
npx --yes @fission-ai/openspec validate --all --strict --no-interactive

# Rust 代码静态检查、单测与 CLI 自检
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p chatfolio-cli -- doctor
```

## Review guidelines（Code Review 规则）

执行代码审查（包括本地 CLI、跨模型独立审查会话/Verifier 与 GitHub PR 审查）时遵守以下准则：

- **审查阶段默认只读**：仅输出缺陷与最小修复建议，不直接修改源码，由开发侧结合源码与 OpenSpec 核实后修复。
- **仅报告实质缺陷（P0 / P1）**：聚焦正确性 Bug、数据损坏风险、安全与隐私越界、OpenSpec `MUST` 要求缺失与跨模块契约回归；忽略纯风格、注释措辞或已由 `cargo clippy -- -D warnings` 覆盖的细节。
- **跳过第三方静态源码**：`crates/core-media/vendor/silk/` 为上游 BSD-3-Clause C 源码，仅检查 `build.rs` 与 `silk_ffi.rs` 绑定边界，不审查第三方 C 代码风格。
- **必查清单**：
  1. **五条红线**：`crates/core-*` 不得引入任何 HTTP/TLS/网络依赖或 `std::net`；源 `xwechat_files` 目录全程只读；Win32 扫描严格限定 `0x0410`（无 `PROCESS_ALL_ACCESS`/注入/调试器 API）；无真实 `wxid`、密钥、`.db`/`.dat`/`.silk`/大二进制入库。
  2. **安全与 FFI 边界**：根 `Cargo.toml` 的 `unsafe_code`/`unwrap_used`/`expect_used = "deny"` 未被弱化；`#[allow(unsafe_code)]` 仅限隔离的私有 FFI 模块，且每处 `unsafe` 句柄/指针生命周期、空指针、缓冲区边界与异常释放路径正确。
  3. **密钥与数据完整性**：密钥明文仅限内存且具备 `zeroize` 擦除，日志/错误/CLI 仅输出 8 位 SHA-256 指纹；SQLCipher 4 页校验、`-wal` 提交边界与 `.tmp` 原子替换在异常中断时不得覆盖既有可用明文库；V2 图片必须过样本魔数头校验；`WxAM` 不可解时诚实返回 `FallbackThumbnail`。
  4. **规范与范围一致**：对照对应 `openspec/changes/<slice>/{spec.md,design.md,tasks.md}` 核验是否漏实现 `MUST` 条款、误勾需真机验证的 `[ ]` 任务，或越界改动无关切片。
- **输出格式**：按 `[P0|P1] 路径:行号 — 根因与影响 + 最小修复建议` 逐条列出；若无实质问题，直接回复 `LGTM`。
