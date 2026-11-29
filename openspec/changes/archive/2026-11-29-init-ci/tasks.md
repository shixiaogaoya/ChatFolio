# 任务清单：init-ci

## 1. OpenSpec 规划与索引同步

- [x] 1.1 创建 `openspec/changes/init-ci/.openspec.yaml`（设置 `skip_specs: true`）、`proposal.md`、`design.md` 与 `tasks.md`
- [x] 1.2 同步更新 `openspec/README.md` 与 `README.md` 路线图中的 `init-ci` 链接与进行中状态，并通过 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`

## 2. 红线自动化审计脚本与单测

- [x] 2.1 实现 `scripts/ci/audit_redlines.py`（纯 Python 标准库，支持 `--repo-root` 与 `--skip-cargo-metadata`），覆盖 Workspace Lints 守卫、`core-*` 依赖树与生产源码零网络审计、Win32 最小权限与 `allow(unsafe_code)` 白名单、Git 跟踪文件隐私与体积门禁
- [x] 2.2 实现 `scripts/ci/test_audit_redlines.py`，覆盖真实仓库通过校验与各类红线正/负例（含 `#[cfg(test)]` 隔离与 `cargo metadata` 传递依赖注入测试）

## 3. GitHub Actions CI 工作流

- [x] 3.1 新增 `.github/workflows/ci.yml`，配置 `main` 分支 `push`/`pull_request` 与 `workflow_dispatch` 触发、`permissions: contents: read`、`concurrency` 及 `openspec-and-policy`（`ubuntu-latest`）与 `rust-windows`（`windows-latest`）双 Job

## 4. 本地全量门禁与远端触发验证

- [x] 4.1 本地运行 `unittest`、`audit_redlines.py`（完整模式与 `--skip-cargo-metadata`）、`openspec validate --all --strict --no-interactive`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [x] 4.2 推送至 GitHub 仓库并在远端 GitHub Actions 触发首次 CI 运行，确认 `openspec-and-policy` 与 `rust-windows` 双 Job 均绿色通过（CI Run #46233427175）
