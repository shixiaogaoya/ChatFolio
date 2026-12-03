# 设计：add-lite-bundle

## 上下文与约束

- 严格遵守 `AGENTS.md` 五条红线与根 `Cargo.toml` 编译约束（`unsafe_code`/`unwrap_used`/`expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 保持零网络依赖；本次不改动 `crates/core-*`。
  2. 微信 `xwechat_files` / `db_storage` 源目录严格只读；新增的系统 `PATH` 探测路径同样执行符号链接拦截与 `canonicalize` 微信源目录防御。
  3. 不引入 `unsafe` 代码，不改变最小只读进程权限 `0x0410`。
  4. 严禁 `ffmpeg.exe` 或真实隐私入库；`installer.nsi` 与脚本修改均通过 `audit_redlines.py` 与 `verify_release_bundle.py`。

## 模块边界与数据流

### 1. 自定义 NSIS 模板升级直覆（`src-tauri/windows/installer.nsi`、`src-tauri/tauri.conf.json`）

- 基线精确取自当前锁定的 `@tauri-apps/cli@2.13.0` 内置 `installer.nsi` 与 `pages/reinstall.nsh`（UTF-8 无 BOM、LF 换行，由 `tauri-bundler` 渲染时自动写 BOM）。
- 在 `Function PageReinstall` 的 `$VersionCompareResult = 1`（升级）分支中，仅当 `$WixUninstallKey == ""`（现有安装为 NSIS 而非 WiX 迁移）时调用 `Abort` 跳过维护询问页，从而进入后续目录/安装流程完成原地覆盖；同版本（`= 0`）维持重装/卸载选择，降级（`= -1`）维持禁用提示，`/P /UPDATE /R` 应用内静默更新与 `hooks.nsh` 逻辑保持不变。

### 2. 系统 `PATH` FFmpeg 探测（`src-tauri/src/ffmpeg.rs`、`commands.rs`、`viewer.rs`、`src/`）

- `FfmpegSource` 新增 `SystemPath`（序列化为 `"system_path"`），优先级：`Custom > Sidecar > SystemPath > None`。
- 新增纯测试友好入口 `resolve_effective_ffmpeg_with_sources(configured_path, exe_dir, path_env)`：
  - 既有 `resolve_effective_ffmpeg_with_exe_dir` 与 `build_app_shell_status_with_paths` 传 `path_env = None`，确保既有单测不受宿主机环境变量污染。
  - 生产入口 `resolve_effective_ffmpeg` 与 `get_app_shell_status` 读取 `std::env::var_os("PATH")`。
- `probe_ffmpeg_in_system_path` 按 `std::env::split_paths(path_env)` 顺序遍历：跳过空项与相对路径，定位 `ffmpeg.exe`（Windows）/`ffmpeg`（非 Windows），经 `fs::symlink_metadata` 拒绝符号链接与目录，经 `validate_path_outside_wechat_source` 与 `canonicalize` + `ensure_not_wechat_source_path_labeled` 拦截微信源目录及 NTFS Junction。
- 前端 `src/lib/tauri.ts`、`viewerUtils.ts`、`App.tsx` 识别 `"system_path"`：聊天视图不误显缩略图降级徽标，设置页显示「系统 PATH 可用」。

### 3. 双变体构建与双轨签名自更新（`src-tauri/build.rs`、`updater.rs`、`scripts/ci/`、`.github/workflows/ci.yml`）

- **编译期变体绑定**：`build.rs` 声明 `cargo:rerun-if-env-changed=CHATFOLIO_BUILD_FLAVOR`；`updater.rs` 定义 `BuildFlavor::{Full, Lite}`（`#[serde(rename_all = "snake_case")]`）及 `parse_build_flavor`、`current_build_flavor`、`updater_target_for_flavor`、`current_updater_target_override`。
  - `Full`（默认）：`target_override = None`（沿用默认平台键 `windows-x86_64`）。
  - `Lite`：`target_override = Some("windows-x86_64-lite")`（在 `build_configured_updater` 中调用 `.target(target)`），更新检查仅匹配 `latest.json` 的 `platforms["windows-x86_64-lite"]`，防止纯净版被自更新覆回完整版。
  - `AppShellStatus` 与 `UpdaterStatusDto` 暴露 `build_flavor`；前端 `UpdaterSection.tsx` 在 `lite` 变体下展示「纯净版」徽标。
- **发布脚本与 CI 协同**：
  - `prepare_release_config.py --flavor full|lite`：`full` 注入 `externalBin: ["binaries/ffmpeg"]`，`lite` 省略 `externalBin`。
  - `build_portable_zip.py --flavor full|lite`：`full` 打包 7 个文件；`lite` 仅打包 `ChatFolio.exe`、`.chatfolio-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`README-PORTABLE.txt`（不含 `ffmpeg.exe` 与 `THIRD_PARTY_FFMPEG_LGPL.txt`）。
  - `generate_release_metadata.py` 支持 `--lite-nsis-exe`、`--lite-sig-file`、`--require-lite-updater`，在 `latest.json` 输出双平台对象，拒绝两者指向同文件。
  - `verify_release_bundle.py` 在 `--repo-only` 校验 `installer.nsi` 存在性、无 BOM 及升级直覆与钩子关键标记；在 `--dist-dir` 校验 Full/Lite 四件套、Lite ZIP 禁含 FFmpeg 文件、`latest.json` 双轨字段与签名匹配。
  - `ci.yml` 的 `bundle-windows` 依次执行 Full 与 Lite 的 `npx tauri build --bundles nsis`（构建间隙清空 `bundle/nsis` 并断言 Lite 安装包体积严格小于 Full），打包双便携 ZIP 并生成统一元数据与 `SHA256SUMS.txt`。

## 风险与权衡

- **自定义 NSIS 模板维护成本**：后续升级 `@tauri-apps/cli` 主/次版本时需人工比对上游 `installer.nsi` 变更；通过 `verify_release_bundle.py` 自动化门禁守卫核心宏与升级直覆标记。
- **测试环境 `PATH` 隔离**：将 `path_env` 作为显式参数传入测试入口，避免装有 `ffmpeg` 的开发者本机或 CI 镜像导致 `None` 预期测试失效。
