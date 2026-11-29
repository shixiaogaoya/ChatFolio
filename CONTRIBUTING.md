# 参与贡献

欢迎参与 MemoTrace（社区开源重写版）的开发与文档改进。提交代码或文档前，请先确认本地开发环境、OpenSpec 小切片流程与安全红线约束。

## 本地开发环境

- **操作系统**：Windows 10 / 11 x64
- **Rust 工具链**：`x86_64-pc-windows-msvc`，MSRV `1.88`（需安装 `clippy`）
- **C/C++ 构建工具**：Visual Studio 2022 MSVC Build Tools + Windows SDK
- **Node.js**：Node.js 20+（CI 使用 Node.js 22）
- **Python**：Python 3（用于运行 `scripts/ci/` 门禁与红线审计脚本）

## OpenSpec 小切片工作流

本项目采用 OpenSpec 管理需求基线与增量交付，所有变更按单一可独立验证的小切片推进。

```mermaid
flowchart LR
    P["提出 proposal"] --> D["编写 design / tasks / spec"]
    D --> I["编码实现"]
    I --> V["OpenSpec 校验与本地检查"]
    V --> R["PR 审查"]
    R --> A["验收并归档"]
```

- **目录命名规则**：严格遵循 `<init|add|fix|refactor>-<1~2词>`（全小写 kebab-case，例如 `add-db-decrypt`、`init-tauri-shell`、`fix-wxam-header`）。
- **文档语言**：除 OpenSpec 校验器必需的英文结构关键字外，所有规格标题、正文与表格统一使用精简中文。
- 完整切片索引与当前进度见 [openspec/README.md](./openspec/README.md)。

## 五条不可妥协红线（摘要）

1. **核心层零联网**：`crates/core-*` 严禁引入任何 HTTP/TLS 客户端或外连代码；仅 `src-tauri` 允许在用户授权下集成更新检查。
2. **源数据严格只读**：严禁写入、加锁或修改微信 `xwechat_files` 原目录。
3. **最小只读权限与零注入**：扫 Key 仅允许 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`），严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码。
4. **严禁真隐私与大二进制入库**：禁止提交真实 `wxid`、密钥、`kvcomm` 文件、真实 `.db`/`.dat`/`.silk` 或大二进制。
5. **FFmpeg 注入边界**：裁剪版 LGPL `ffmpeg` 仅在 CI 构建期下载校验后随包分发，不得提交进源码树。

完整规范与 Rust FFI / `unsafe` 边界要求见 [AGENTS.md](./AGENTS.md)。

## 测试样本与文件门禁规则

`scripts/ci/audit_redlines.py` 会对所有 Git 跟踪文件执行静态审计，提交前请注意：

- **全合成测试数据**：单元测试与文档示例只能使用代码合成样本，禁止任何真实 `.db`、`.dat`、`.silk`、密钥或 `kvcomm` 统计文件。
- **合成 `wxid` 前缀限制**：文档或测试中出现的 `wxid_*` 必须使用审计白名单允许的合成前缀（例如 `wxid_demo`、`wxid_test`、`wxid_synthetic`、`wxid_sample`、`wxid_alice`、`wxid_bob`、`wxid_charlie`、`wxid_self`、`wxid_alpha`、`wxid_beta`、`wxid_offline`、`wxid_fake`、`wxid_mock`、`wxid_example`、`wxid_placeholder` 等），且不得包含含真实个人绝对路径的 `xwechat_files/.../wxid_*` 片段。
- **单文件体积上限**：除锁文件外，Git 跟踪的单文件不得超过 `512 KiB`（`524288` 字节），且不得包含禁用扩展名或非源码/非文档的 `ffmpeg*` 二进制。

## 提交前本地检查清单

以下检查与 [`.github/workflows/ci.yml`](./.github/workflows/ci.yml) 对齐，建议在提交 PR 前全部通过：

```powershell
# 前端类型检查与构建
npm run typecheck
npm run build

# Rust 静态检查、单元测试与 CLI 自检
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p memotrace-cli -- doctor

# 红线审计与 OpenSpec 严格校验
python scripts/ci/audit_redlines.py
npx --yes @fission-ai/openspec validate --all --strict --no-interactive
```

## 代码审查与提交约定

- **代码审查标准**：仅关注实质缺陷（`P0` / `P1`，如正确性 Bug、数据损坏风险、安全与隐私越界、OpenSpec `MUST` 条款缺失与跨模块契约回归），格式为 `[P0|P1] 路径:行号 — 根因与影响 + 最小修复建议`。详见 [AGENTS.md](./AGENTS.md#review-guidelinescode-review-规则)。
- **提交信息风格**：推荐使用 Conventional Commits 搭配简短中文说明，例如：
  - `feat(tauri-shell): 初始化 Tauri v2 桌面壳层、React 前端与 config.json 持久化`
  - `docs(openspec): 归档 init-ci 切片`
  - `ci(init-ci): 新增红线审计脚本与 GitHub Actions 质量门禁`
