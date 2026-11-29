# 设计：CI 构建期拉取校验 LGPL FFmpeg 并作为 Tauri Sidecar 集成

## 上下文与约束

- 承接 `add-media-decode`、`add-chat-viewer`、`add-html-export`、`add-data-export` 与 `fix-emoji-cache` 建立的纯离线 WxAM 拆包解帧与降级体系（业务动机与不做边界见 `proposal.md`）。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` 编译约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 零网络依赖；`ffmpeg` 仅在 CI 构建期下载，应用运行期全程不联网拉取外部工具。
  2. 微信 `xwechat_files` 源目录严格只读；运行期自定义 `ffmpeg_path` 与 sidecar 探测路径均强制拒绝落入微信源目录。
  3. 不涉及进程权限提升或内存扫描变更。
  4. 严禁 `ffmpeg.exe` 或 ZIP 压缩包进入 Git；单测一律采用临时目录合成 ZIP 与轻量 mock 脚本。
  5. 仅允许引入经 `SHA-256` 与 `-buildconf` 验证的 LGPL 静态构建，拒绝任何 `--enable-gpl` 或 `--enable-nonfree` 产物。

## 模块边界与数据流

### 1. 不可变来源清单与 CI 获取校验（`scripts/ci/` & `.github/workflows/ci.yml`）

- **来源清单（`scripts/ci/ffmpeg-manifest.json`）**：
  - 锁定 `source_repo = "FFmpeg-Builds/FFmpeg-Builds"`（原 `BtbN/FFmpeg-Builds` 迁移后的官方组织仓）、长期保留 2 年的月末不可变标签 `release_tag = "autobuild-2026-10-31-12-59"` 与静态单文件资产 `ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-8.1.zip`（`license = "LGPL-2.1-or-later"`），附带官方 `checksums.sha256` 与 GitHub Release API `digest` 双源一致的 `archive_sha256`。
  - `binary_sha256` 允许留空字符串（避免为获取内部哈希而手工下载大包），但在清单非空时脚本强制校验解压出的 `bin/ffmpeg.exe` 哈希。
  - `output_rel_path` 固定为 `src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe`（符合 Tauri v2 Windows sidecar 目标三元组命名约定，且已被 `.gitignore` 的 `src-tauri/binaries/*.exe` 排除出 Git）。
- **获取与校验脚本（`scripts/ci/fetch_ffmpeg.py`）**：
  - 纯 Python 3 标准库实现，支持 `--manifest`、`--verify-manifest`、`--local-archive`、`--output`、`--verify-lgpl`、`--skip-download-if-valid`。
  - **离线清单校验（`--verify-manifest`）**：校验 `schema_version == 1`、全部必需字段存在、许可属于 LGPL 集合、URL 使用 `https://` 且路径与 `release_tag`/`asset_name` 匹配、禁止 `latest`/滚动标签、禁止文件名含 `gpl` 独立段或 `-shared`、校验 64 位十六进制 `SHA-256` 格式、校验 `binary_member_suffix` 与 `output_rel_path` 无路径穿越。
  - **安全下载与解压数据流**：
    1. 若启用 `--skip-download-if-valid` 且输出文件已存在为常规非符号链接文件：若清单提供 `binary_sha256` 则校验文件哈希匹配，否则核对同目录 `THIRD_PARTY_FFMPEG_LGPL.txt` 记录的 `release_tag` 与 `archive_sha256` 一致；若同时启用 `--verify-lgpl` 则复验输出文件，全部通过直接复用。
    2. 远程下载通过 `urllib.request`（仅允许 `https://`）分块流式写入同目录临时文件并同步计算 `SHA-256`；传入 `--local-archive` 时同样对本地 ZIP 计算并校验 `archive_sha256`。
    3. 全量扫描 ZIP 成员目录，拦截绝对路径、Windows 盘符、`..` 路径段及 POSIX 符号链接成员（防范 zip-slip）；精确匹配唯一一个 `binary_member_suffix` 常规文件并带体积上限流式解压到同目录临时 staging 文件（保留原文件扩展名以便 Windows 执行校验）。
    4. 若清单 `binary_sha256` 非空则强制校验；若启用 `--verify-lgpl` 则**在原子替换前**对 staging 文件执行 `-buildconf`（拒绝 `--enable-gpl` / `--enable-nonfree`）、`-decoders`（校验存在 `hevc`）与 `-encoders`（校验存在 `mjpeg` 与 `png`）。
    5. 全部校验通过后调用 `os.replace` 原子替换目标路径，并在同目录原子写入 `THIRD_PARTY_FFMPEG_LGPL.txt`（记录版本、许可、源仓、tag、下载 URL、压缩包与二进制 `SHA-256` 及 LGPL 源码获取说明）；任意失败分支在 `finally` 中立即清理全部临时文件并返回非零退出码。
- **CI 门禁接入（`.github/workflows/ci.yml`）**：
  - `openspec-and-policy` 作业新增 `python3 scripts/ci/fetch_ffmpeg.py --verify-manifest` 步骤（与 `unittest discover` 共同离线守卫脚本与清单）。
  - `changes` 过滤的 `rust_re` 显式纳入 `src-tauri/tauri.*.conf.json`，确保叠加配置变动必触发 Windows 侧检查。

### 2. Tauri 叠加配置边界（`src-tauri/tauri.ffmpeg.conf.json`）

- 独立存放 `{"bundle": {"externalBin": ["binaries/ffmpeg"]}}`，基础 `src-tauri/tauri.conf.json` 保持不含 `externalBin`。
- 日常开发与 `cargo clippy` / `cargo test` 默认仅加载基础 `tauri.conf.json`，不会因本地未下载 `ffmpeg` 二进制而编译失败；发布流水线在执行 `fetch_ffmpeg.py --verify-lgpl` 落盘后，通过 `tauri build --config src-tauri/tauri.ffmpeg.conf.json` 合并打包 sidecar。

### 3. 桌面宿主运行期解析与安全防线（`src-tauri/src/`）

- **解析器（`src-tauri/src/ffmpeg.rs`）**：
  - 定义 `FfmpegSource::{Custom, Sidecar, None}`（`#[serde(rename_all = "snake_case")]`）与 `EffectiveFfmpeg { path: Option<PathBuf>, source: FfmpegSource }`。
  - 提供 `resolve_effective_ffmpeg(configured_path: Option<&str>)` 与可测试的 `resolve_effective_ffmpeg_with_exe_dir(configured_path: Option<&str>, exe_dir: Option<&Path>)`：
    1. **自定义路径优先（`Custom`）**：`configured_path` 去除空白后非空时，复用 `crate::config::validate_and_normalize_ffmpeg_path` 校验，并用 `fs::symlink_metadata` 确认为存在、非符号链接的常规文件；满足则返回 `Custom`。
    2. **内置 Sidecar 回退（`Sidecar`）**：当未配置自定义路径或自定义路径失效/不合规时，按 `ffmpeg.exe` → `ffmpeg-x86_64-pc-windows-msvc.exe` → `binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 顺序在 `exe_dir` 下探测；每个候选均强制经 `fs::symlink_metadata` 确认非符号链接常规文件，并复用 `config.rs` 微信源目录防御逻辑确认其及规范化路径均不落入 `xwechat_files` / `db_storage`，命中即返回 `Sidecar`。
    3. **诚实降级（`None`）**：均未命中返回 `EffectiveFfmpeg { path: None, source: FfmpegSource::None }`，下游 WxAM 解码沿既有契约返回 `DecodeOutcome::FallbackThumbnail`。
- **调用链与 DTO 扩展**：
  - `src-tauri/src/viewer.rs` 与 `src-tauri/src/export.rs` 统一改为通过 `resolve_effective_ffmpeg` 获取有效路径，使聊天浏览与离线导出均无缝受益于内置 LGPL sidecar。
  - `AppShellStatus`（`commands.rs`）新增 `ffmpeg_source: FfmpegSource` 与 `ffmpeg_available: bool`；`ViewerAccountContextDto`（`viewer.rs`）保留 `has_ffmpeg_configured: bool`（与 `ffmpeg_source != FfmpegSource::None` 一致）并新增 `ffmpeg_source: FfmpegSource`，保持完全向后兼容。

### 4. 前端状态呈现（`src/`）

- `src/lib/tauri.ts` 新增 `FfmpegSource = "custom" | "sidecar" | "none"` 及可选 DTO 字段，演示模式与旧版后端响应按 `has_ffmpeg_configured` 安全回退。
- `src/App.tsx` 设置页 `ffmpeg_path` 区块展示当前生效来源状态徽标，并说明正式安装包留空即自动启用内置 LGPL sidecar，仅在覆盖版本或源码调试时手填绝对路径。
- `MessageStreamPane.tsx` 与 `MessageDetailModal.tsx` 按 `ffmpeg_source` 区分显示 `WxAM: 内置 LGPL ffmpeg`、`WxAM: 自定义 ffmpeg` 与 `WxAM: 降级缩略图`。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 上游 FFmpeg 版本锚定 | **固定 `FFmpeg-Builds/FFmpeg-Builds` 月末长期保留不可变 tag（`autobuild-2026-10-31-12-59`）+ `SHA-256`** | **引用滚动 `latest` tag 或日构建 tag**：`latest` 每日变更会导致 `SHA-256` 漂移破坏构建可复现性，非月末日构建会被上游轮转清理导致历史版本无法复建 |
| FFmpeg 链接形态 | **选用静态单文件 `win64-lgpl`（非 `-shared`）** | **选用 `-shared` 多 DLL 包**：需同步分发并校验多个 `.dll`，与 Tauri 单可执行 `externalBin` sidecar 模型不匹配且易受 DLL 劫持 |
| Sidecar 打包配置方式 | **独立叠加配置 `src-tauri/tauri.ffmpeg.conf.json`** | **直接写入基础 `src-tauri/tauri.conf.json`**：Tauri 构建脚本在编译期检查 `externalBin` 存在性，会阻断未下载二进制的本地开发者与基础 CI 测试 |
| 自定义路径失效处理 | **`Custom > Sidecar > None` 自动回退并保留状态可见性** | **自定义路径失效时直接报错阻断 WxAM**：用户在迁移目录或清理本机工具后仍可由内置 LGPL sidecar 兜底，且界面通过来源徽标诚实提示当前生效来源 |

## 风险与权衡

- **[风险] 上游月末归档资产在 2 年保留期后可能归档下线** → **缓解**：清单集中管理于单一文件 `scripts/ci/ffmpeg-manifest.json`，并支持 `--local-archive` 离线归档注入；临近保留期时仅需更新不可变 tag 与官方 `archive_sha256` 即可平滑滚动。
- **[风险] 仅校验 ZIP 哈希时，若上游错误打包了含 GPL/nonfree 的构建会导致合规风险** → **缓解**：`fetch_ffmpeg.py --verify-lgpl` 在原子替换目标路径之前执行提取二进制的 `-buildconf`、`-decoders`、`-encoders` 实测校验，命中 `--enable-gpl` / `--enable-nonfree` 或缺少 `hevc`/`mjpeg`/`png` 立即销毁临时文件并中止构建。
- **[风险] 本地无真实 168 MB 上游压缩包与 GitHub Actions 打包环境，无法在单次离线开发会话中完成端到端安装包实测** → **缓解**：脚本通过合成临时 ZIP 与 mock 可执行脚本完整覆盖哈希校验、zip-slip 防护与 LGPL 校验单测，Rust 侧通过临时目录与符号链接样本覆盖解析优先级与安全防线；真实 CI 拉取、叠加打包与 Windows 真机 WxAM 解帧实测项独立保留在 `tasks.md` 末节待实测。
