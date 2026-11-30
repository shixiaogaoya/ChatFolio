# 任务清单：add-release-bundle

## 1. OpenSpec 规范草案与索引同步

- [x] 1.1 起草 `openspec/changes/add-release-bundle/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与增量 `specs/updater/spec.md`（仅含 `## ADDED Requirements`，遵守中文规范与五条红线），并通过 `npx --yes @fission-ai/openspec validate add-release-bundle --strict --no-interactive`
- [x] 1.2 同步更新 `openspec/README.md`（将 `add-auto-updater` 标为 `已归档（含未实测留痕）`，将 `add-release-bundle` 链入并标为 `进行中`）并通过全量 OpenSpec 严格校验

## 2. 发布脚本、工作流与公开合规文档（`scripts/ci/`、`.github/workflows/` & 文档）

- [x] 2.1 实现纯 Python 3 标准库脚本 `scripts/ci/prepare_release_config.py`、`build_portable_zip.py`、`generate_release_metadata.py` 与 `verify_release_bundle.py`（支持 `--repo-only` 与 `--dist-dir` 双模式脱敏与完整性核验）
- [x] 2.2 编写离线单测 `scripts/ci/test_release_scripts.py` 覆盖 4 个脚本的正常组装/元数据生成/核验路径与各类拦截异常路径，通过 `python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`
- [x] 2.3 新增 `.github/workflows/release.yml`（支持 `v*.*.*` tag 与 `workflow_dispatch` `dry_run`，默认 Draft Release）并更新 `.github/workflows/ci.yml` 在 `openspec-and-policy` 增加 `verify_release_bundle.py --repo-only`
- [x] 2.4 新增 `THIRD_PARTY_NOTICES.md` 与 `docs/release.md`，同步更新 `README.md` 与 `docs/architecture.md` 反映 M0–M4 真实状态与真机待实测留痕，通过 `python -B scripts/ci/verify_release_bundle.py --repo-only`

## 3. 便携模式统一运行形态与 NSIS 配置（`src-tauri` & `src/`）

- [x] 3.1 新建 `src-tauri/src/portable.rs` 实现 `RuntimeMode`、`detect_runtime_mode*` 与 `resolve_portable_paths`，在 `lib.rs`/`config.rs`/`updater.rs`/`commands.rs` 统一复用并新增 `AppShellStatus.runtime_mode`，更新 `src-tauri/tauri.conf.json` 补充 `bundle.windows.nsis`（保持不含 `externalBin` 与 `createUpdaterArtifacts`），补全离线单测并通过 `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test -p memotrace-app`
- [x] 3.2 更新 `src/lib/tauri.ts`、`src/components/settings/UpdaterSection.tsx` 与 `src/App.tsx` 展示安装版/便携版运行形态徽标及便携手动覆盖升级指引，通过 `npm run typecheck` 与 `npm run build`

## 4. 本地全量门禁与需真实发布环境实测项

- [x] 4.1 本地执行全量门禁：`npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`python -B scripts/ci/audit_redlines.py`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/fetch_ffmpeg.py --verify-manifest`、`python -B scripts/ci/verify_release_bundle.py --repo-only`、`npm run typecheck`、`npm run build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor`
- [ ] 4.2 真实 GitHub Actions `release.yml` 打包、Windows NSIS 安装与 Portable ZIP 真机实测：在真实 GitHub Actions `windows-latest` 跑通 `dry_run` 与签名 tag 发版，验证 Draft Release 产物、`SHA256SUMS.txt`/`latest.json`，并在干净 Windows 10/11 真机实测 NSIS 安装版（`currentUser`）与 Portable ZIP（数据严格隔离于同目录 `data/` 与 `workspace/` 不触碰 `%LOCALAPPDATA%`）（部分实测留痕：`dry_run` Run `46370118195` 已在 `windows-latest` 跑通，下载产物通过 `verify_release_bundle.py --dist-dir`，且便携版已实测隔离创建 `data/` 与 `workspace/config.json` 并零修改 `%LOCALAPPDATA%\MemoTrace`；尚待签名 tag 发版、`latest.json` 与 NSIS 安装版真机实测）

## Workflow follow-up

- 待第 1–3 节与 4.1 全量本地门禁通过且独立审查 `LGTM` 后（4.2 真实 `release.yml` 打包与真机实测项按项目留痕规范如实保留未勾选状态），执行 `npx --yes @fission-ai/openspec archive add-release-bundle` 归档合入 `openspec/specs/updater/spec.md`。
