# 设计：CI 双 Job 门禁与红线自动化审计

## 上下文与约束

- 项目基线为 `x86_64-pc-windows-msvc`（MSRV `1.88`）下的 6-crate Rust Workspace，尚未引入 `src-tauri/` 与前端工程；OpenSpec 与策略审计脚本在 Linux 与 Windows 均可运行，而 Win32 相关 crate 编译与 `memotrace-cli doctor` 需在 Windows Runner 执行。
- 审计脚本不得引入第三方 Python 依赖，须仅使用 Python 3 标准库并显式采用 UTF-8 编码读写，确保 GitHub Hosted Runner 开箱即用且不污染本地环境。
- CI 工作流须遵守最小权限原则，避免未受控的外部下载或缓存投毒风险。

## 模块边界

1. **`.github/workflows/ci.yml`（CI 编排层）**：
   - 仅负责触发条件（`push`/`pull_request` 到 `main` 与 `workflow_dispatch`）、最小工作流权限（`permissions: contents: read`）、同分支并发取消（`concurrency`）与双 Job 调度，不内嵌复杂审计逻辑。
   - **Job 1 `openspec-and-policy`（`ubuntu-latest`）**：检出代码并安装 Node.js 22，执行 OpenSpec 严格校验（`npx --yes @fission-ai/openspec validate --all --strict --no-interactive`）、运行审计脚本单测，并调用 `audit_redlines.py --skip-cargo-metadata` 在数秒内完成静态规范、源码红线与隐私文件门禁。
   - **Job 2 `rust-windows`（`windows-latest`）**：安装稳定版 Rust 工具链（含 `clippy`）并挂载 `Swatinem/rust-cache@v2`，依次运行审计单测、完整红线审计（含 `cargo metadata` 传递依赖树解析）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor`。
2. **`scripts/ci/audit_redlines.py`（核心审计引擎）**：
   - 对外暴露 `--repo-root` 与 `--skip-cargo-metadata` CLI 参数，内部拆分为 4 个独立检查模块并汇总违规项（精确到文件路径、行号与原因），任一违规即返回非零退出码。
   - **依赖树检查**：调用 `cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc`，从 `resolve.nodes` 递归遍历所有 `memotrace-core-*` 包的普通依赖（仅检查 `dep_kinds` 为普通依赖的边，避免误伤 dev/build 工具链），阻断网络/TLS crate。支持在测试中注入解析后的 metadata JSON。
   - **Rust 源码词法剔除扫描**：先剥离 `//` 行注释、支持嵌套的 `/* ... */` 块注释以及 `#[cfg(test)]` 测试模块块，再对生产代码匹配网络 API 与 Win32 越权/注入符号，避免注释说明或单测负面断言（如 `core-key` 中对非法掩码的拒绝测试）引发误报；`#[allow(unsafe_code)]` 白名单扫描则覆盖全部 `.rs` 文件（含测试），仅放行 `crates/core-key/src/win32_ffi.rs` 与 `crates/core-media/src/silk_ffi.rs`。
   - **Git 跟踪文件门禁**：优先通过 `git -C <repo_root> ls-files -z` 枚举已跟踪文件（临时测试目录无 `.git` 时支持回退遍历），确保未跟踪的本地工作区数据不干扰判定，同时阻断任何已被 `git add` 的敏感库、密钥、大二进制或非合成 `wxid_` 泄漏。
3. **`scripts/ci/test_audit_redlines.py`（标准库回归测试）**：
   - 使用 `unittest` 与临时目录构造隔离样本，覆盖真实仓库基线放行、各红线正反例（含 `#[cfg(test)]` 放行 vs 生产代码拦截、嵌套注释处理、依赖树传递命中等）。

## 错误恢复与合规隔离

- **无 Rust 环境快速反馈**：`openspec-and-policy` 通过 `--skip-cargo-metadata` 独立于 Rust 工具链运行，即便后续引入前端改动或规范修改，也能在 Linux Runner 快速拦截格式、隐私与源码红线问题，避免等待 Windows Runner 排队。
- **第三方与自测目录隔离**：审计引擎显式跳过上游 BSD-3-Clause C 源码目录 `crates/core-media/vendor/silk/`，文本隐私扫描跳过包含故意构造违规模式字面量的 `scripts/ci/` 测试目录，防止自激误报。
- **只读与零外联**：`ci.yml` 不配置 `ffmpeg` 下载、签名密钥或发布权限；`openspec-and-policy` 与 `rust-windows` 均不对仓库或本地工作目录产生持久写入，确保失败时可安全重试。
