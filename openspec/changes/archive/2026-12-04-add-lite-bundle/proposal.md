# 提案：add-lite-bundle（NSIS 升级直覆、完整版/纯净版双轨发布与系统 PATH FFmpeg 探测）

## 动机

1. **手动双击 NSIS 安装包升级体验割裂**：当前默认 NSIS 模板在检测到已安装旧版本时默认勾选“安装前卸载”，手动双击新版 `*-setup.exe` 升级时会触发旧卸载器并弹出确认窗口；应改为升级已有 NSIS 安装时跳过卸载页直接原地覆盖。
2. **完整版含大体积 FFmpeg 导致每次更新耗时较长**：`scripts/ci/ffmpeg-manifest.json` 引入的静态 LGPL `ffmpeg.exe` 解出后超过百余 MB，且采用 `lzma` 固实压缩；对于不需要 `WxAM`（`wxgf`）原图解帧或本机已安装 `ffmpeg` 的用户，每次安装与更新都要重复下载并解压 `ffmpeg.exe`。
3. **补充系统 `PATH` 自动探测 `ffmpeg`**：运行期仅支持手动配置 `ffmpeg_path` 或同目录 sidecar；支持探测系统 `PATH` 中合规的 `ffmpeg` 后，纯净版（Lite）用户无需反复手填即可复用本机已有的 `ffmpeg`。

## 变更范围

- **NSIS 模板升级直覆**：基于 `@tauri-apps/cli@2.13.0` 提取 `src-tauri/windows/installer.nsi`，通过 `bundle.windows.nsis.template` 启用；升级已有 NSIS 安装时跳过卸载询问页直接覆盖，保留同版本维护、降级拦截与 WiX 迁移分支。
- **系统 `PATH` FFmpeg 探测**：扩展 `src-tauri/src/ffmpeg.rs` 解析顺序为 `Custom > Sidecar > SystemPath > None`，保持非符号链接常规文件与微信源目录（含 NTFS Junction）隔离防线，并在 `commands.rs`、`viewer.rs`、`export.rs` 与前端设置页/浏览页呈现 `system_path`。
- **完整版（Full）与纯净版（Lite）双变体及双轨自更新**：
  - 通过编译期环境变量 `CHATFOLIO_BUILD_FLAVOR` 区分 `full`（默认）与 `lite`，`lite` 绑定更新 target `windows-x86_64-lite`，`full` 维持 `windows-x86_64` 兼容既有安装。
  - `scripts/ci/` 与 `.github/workflows/ci.yml` 单次 CI 同步产出 Full 与 Lite 的 NSIS 安装包、`.sig` 签名、Portable ZIP，并在 `latest.json` 中同时输出双平台更新入口。
- **规范与文档同步**：更新 `openspec/specs/{updater,media-decode}/spec.md`、`docs/release.md` 与 `openspec/README.md`。

## 不做边界

- **不违背核心层零联网与不运行时自动下载 `ffmpeg` 红线**：`crates/core-*` 保持绝对零网络依赖，纯净版缺失 `ffmpeg` 时仍严格回落 `FallbackThumbnail`，绝不在运行期自行拉取第三方二进制。
- **不移除完整版开箱即用体验**：完整版继续随包附带经校验的 LGPL `ffmpeg` sidecar。
- **不引入第三方裁剪构建流水线**：维持现有 `FFmpeg-Builds` 不可变 LGPL 清单与 `fetch_ffmpeg.py` 验真流程。
