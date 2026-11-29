# 提案：CI 构建期拉取校验 LGPL FFmpeg 并作为 Tauri Sidecar 集成

## Why

- 当前 `crates/core-media` 的 WxAM（`wxgf`）原图解帧依赖外部 `ffmpeg` 可执行文件，桌面端仅在用户手动配置 `GlobalConfig.ffmpeg_path` 时生效；普通 Windows 用户安装后若未自行安装并配置 `ffmpeg`，所有 WxAM 原图与动态表情只能降级为缩略图。
- 遵循 `AGENTS.md` 第 4、5 条红线，仓库严禁提交 `ffmpeg.exe` 等大体积二进制文件，亦不得在应用运行期发起联网自动下载；必须在 CI 构建阶段从可信上游固定不可变版本下载、校验 `SHA-256` 与 LGPL 合规构建标志后，作为 Tauri `externalBin` sidecar 随安装包分发。
- 桌面端既需要自动发现内置 LGPL sidecar，也需要保留用户显式配置本机 `ffmpeg_path` 的覆盖能力，并确保源码本地开发与 `cargo test` 在未下载 `ffmpeg.exe` 时仍可零阻塞通过。

## What Changes

- **固定不可变 LGPL FFmpeg 清单与 CI 获取校验脚本（`scripts/ci/` & `.github/workflows/ci.yml`）**：
  - 新增 `scripts/ci/ffmpeg-manifest.json`，锁定 `FFmpeg-Builds/FFmpeg-Builds`（原 `BtbN/FFmpeg-Builds` 迁移组织）长期保留的月末不可变标签 `autobuild-2026-10-31-12-59` 下的静态单文件 `win64-lgpl` ZIP 资产及其官方 `checksums.sha256`。
  - 新增纯 Python 3 标准库脚本 `scripts/ci/fetch_ffmpeg.py` 与离线单测 `scripts/ci/test_fetch_ffmpeg.py`，支持 `--verify-manifest` 离线清单校验、`--local-archive`、流式下载与 `SHA-256` 校验、zip-slip 路径穿越防护、`--verify-lgpl`（校验 `-buildconf` 拒绝 `--enable-gpl` / `--enable-nonfree` 并核验存在 `hevc` 解码器及 `mjpeg`/`png` 编码器）、`--skip-download-if-valid`、原子落盘与同目录生成 `THIRD_PARTY_FFMPEG_LGPL.txt`。
  - 更新 `.github/workflows/ci.yml`，在 `openspec-and-policy` 门禁执行 `python3 scripts/ci/fetch_ffmpeg.py --verify-manifest`，并将 `src-tauri/tauri.*.conf.json` 纳入 `changes` 过滤的 `rust_re`。
- **Tauri 叠加配置隔离 Sidecar 打包边界（`src-tauri/tauri.ffmpeg.conf.json`）**：
  - 新增独立叠加配置 `src-tauri/tauri.ffmpeg.conf.json`，仅声明 `{"bundle": {"externalBin": ["binaries/ffmpeg"]}}`，保持基础 `src-tauri/tauri.conf.json` 不含 `externalBin`，避免本地无二进制时阻断 `cargo clippy` / `cargo test` / 开发编译。
- **桌面宿主运行期解析优先级与安全防线（`src-tauri/src/`）**：
  - 新增 `src-tauri/src/ffmpeg.rs`，定义 `FfmpegSource`（`custom` / `sidecar` / `none`）与 `EffectiveFfmpeg`，按 `Custom > Sidecar > None` 优先级解析：合法且非符号链接的自定义路径优先，缺失或无效时自动回退至可执行文件同目录候选 sidecar（`ffmpeg.exe`、`ffmpeg-x86_64-pc-windows-msvc.exe`、`binaries/ffmpeg-x86_64-pc-windows-msvc.exe`），并复用 `config.rs` 微信源目录防御逻辑与 `fs::symlink_metadata` 拒绝符号链接/目录。
  - 将 `src-tauri/src/viewer.rs` 与 `src-tauri/src/export.rs` 统一接入 `resolve_effective_ffmpeg`，在 `AppShellStatus` 新增 `ffmpeg_source` 与 `ffmpeg_available`，在 `ViewerAccountContextDto` 保留 `has_ffmpeg_configured` 并新增 `ffmpeg_source`。
- **前端来源状态可视化（`src/`）**：
  - 更新 `src/lib/tauri.ts`、`src/lib/syntheticViewerDemo.ts`、`src/App.tsx`、`src/components/viewer/MessageStreamPane.tsx` 与 `src/components/viewer/MessageDetailModal.tsx`，按 `ffmpeg_source`（缺省时向后兼容回退）展示内置 LGPL sidecar、自定义本机路径或降级缩略图状态。
- **明确不做的边界**：
  - 严禁向 Git 提交任何 `ffmpeg.exe`、DLL 或压缩包，也不在运行期提供自动下载 `ffmpeg` 的网络逻辑；
  - 不修改基础 `src-tauri/tauri.conf.json` 或放宽根 `Cargo.toml` 的 `unsafe_code`/`unwrap_used`/`expect_used = "deny"`；
  - 不涉及 `add-auto-updater`（自动更新）与 `add-release-bundle`（NSIS / Portable ZIP 发布流水线）。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `media-decode` 能力域上增量扩展 FFmpeg LGPL CI 构建获取与运行期 sidecar 集成契约 -->

### Modified Capabilities

- `media-decode`: 新增不可变 LGPL FFmpeg 清单与 CI 获取校验、Tauri 叠加配置隔离 sidecar 打包边界、桌面宿主 `Custom > Sidecar > None` 运行期安全解析与前端来源状态展示契约

## Impact

- **`scripts/ci/` & `.github/workflows/ci.yml`**：新增 `ffmpeg-manifest.json`、`fetch_ffmpeg.py` 与 `test_fetch_ffmpeg.py`，在 CI 策略门禁固化离线清单校验与单测。
- **`src-tauri/tauri.ffmpeg.conf.json`**：提供发布构建期 `--config` 叠加配置，不污染日常开发配置。
- **`src-tauri/src/`**：新增 `ffmpeg.rs` 并在 `lib.rs`、`config.rs`、`commands.rs`、`viewer.rs`、`export.rs` 集成运行期解析与向后兼容 DTO。
- **`src/`**：更新 TypeScript 类型、演示数据、设置页状态徽标与聊天浏览页 WxAM 状态标签。
