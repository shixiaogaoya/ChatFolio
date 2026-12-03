# 任务清单：add-lite-bundle

## 1. OpenSpec 规范与自定义 NSIS 模板

- [x] 1.1 创建 `openspec/changes/add-lite-bundle/` 提案、设计与增量规范并运行 `openspec validate add-lite-bundle --strict --no-interactive`
- [x] 1.2 基于 `@tauri-apps/cli@2.13.0` 提取生成 UTF-8 无 BOM 的 `src-tauri/windows/installer.nsi`，在升级现有 NSIS 安装（`$VersionCompareResult = 1` 且 `$WixUninstallKey == ""`）时直接跳过卸载询问页覆盖，并在 `src-tauri/tauri.conf.json` 配置 `bundle.windows.nsis.template`

## 2. Rust 桌面宿主：系统 PATH 探测与双变体自更新

- [x] 2.1 在 `src-tauri/src/ffmpeg.rs` 扩展 `FfmpegSource::SystemPath` 与 `resolve_effective_ffmpeg_with_sources`，按 `Custom > Sidecar > SystemPath > None` 解析并拦截相对路径、符号链接及微信源目录（含 NTFS Junction），保持既有 `_with_exe_dir` 隔离，并补充完整离线单测
- [x] 2.2 在 `src-tauri/build.rs` 声明 `cargo:rerun-if-env-changed=CHATFOLIO_BUILD_FLAVOR`，在 `src-tauri/src/updater.rs`、`commands.rs` 与 `viewer.rs` 新增 `BuildFlavor::{Full, Lite}`、`windows-x86_64-lite` 更新目标隔离及 `AppShellStatus`/`UpdaterStatusDto` `build_flavor` 与 `SystemPath` 集成单测

## 3. 前端状态呈现与设置页对齐

- [x] 3.1 更新 `src/lib/tauri.ts`、`src/components/viewer/viewerUtils.ts`、`src/App.tsx` 与 `src/components/settings/UpdaterSection.tsx`，支持 `system_path` 状态徽标与正确隐藏降级提示、展现 `纯净版` 徽标与引导文案

## 4. 发布脚本、CI 流水线与文档

- [x] 4.1 扩展 `scripts/ci/{prepare_release_config.py, build_portable_zip.py, generate_release_metadata.py, verify_release_bundle.py, test_release_scripts.py}` 支持 Full + Lite 双变体叠加配置、便携包组装、`latest.json` 双平台输出及 `installer.nsi`/双变体门禁校验
- [x] 4.2 更新 `.github/workflows/ci.yml`（`bundle-windows` 单次运行构建并签名 Full + Lite 双变体并断言体积隔离）与 `docs/release.md`、`openspec/README.md`

## 5. 全量本地门禁校验与真实环境待实测留痕

- [x] 5.1 运行全部本地门禁（`openspec validate --all --strict --no-interactive`、`audit_redlines.py`、`unittest discover`、`fetch_ffmpeg.py --verify-manifest`、`verify_release_bundle.py --repo-only`、`npm run typecheck`、`npm run build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo run -p chatfolio-cli -- doctor`）全部通过
- [ ] 5.2 在 Windows 真机实测手动双击新版 NSIS 安装包直接覆盖升级（不弹出卸载确认页），以及在 GitHub Actions `bundle-windows` 实测 Full/Lite 四件套构建与双轨自更新（需真机与真实 CI 流水线验收）
