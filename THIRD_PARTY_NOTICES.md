# 第三方开源组件与随包分发声明（THIRD_PARTY_NOTICES）

本文件汇总 **ChatFolio（语册）** 自身许可证及随源码编入或随 Windows 正式安装包/便携版分发的第三方组件许可与源码获取说明。另可参阅 [LICENSE](./LICENSE) 与 [NOTICE.md](./docs/NOTICE.md)。

---

## 1. ChatFolio（语册）主项目

- **自有代码许可证**：MPL-2.0（完整文本见 [LICENSE](./LICENSE)）
- **版权声明**：
  - `Copyright (c) 2026 ChatFolio Contributors`
- **对应源码**：从 [GitHub Releases](https://github.com/shixiaogaoya/ChatFolio/releases) 打开与你下载的二进制相同版本的发行页，获取该版本的 **Source code**。
- **项目沿革**：见 [NOTICE.md](./docs/NOTICE.md)。

---

## 2. Skype SILK v3 Audio Codec SDK

- **引入位置**：`crates/core-media/vendor/silk/`（通过 `build.rs` 与 `cc` 静态编入，实现进程内 SILK v3 语音直转 24kHz/16-bit WAV）
- **许可证**：BSD-3-Clause License
- **版权声明**：`Copyright (c) 2006-2012, Skype Limited. All rights reserved.`
- **完整许可文本**：见仓库内 [crates/core-media/vendor/silk/LICENSE](./crates/core-media/vendor/silk/LICENSE)

---

## 3. 随包分发 FFmpeg（LGPL 静态构建）

- **许可证**：`LGPL-2.1-or-later`（GNU Lesser General Public License v2.1 or later）
- **用途**：仅用于离线解帧微信私有 WxAM（`wxgf`）原图与表情；不参与网络传输。
- **合规边界**：
  - 源码仓库严格不提交任何 `ffmpeg.exe` 二进制或压缩包；
  - 正式安装包与免安装便携版在 CI 构建期依据不可变清单 [scripts/ci/ffmpeg-manifest.json](./scripts/ci/ffmpeg-manifest.json) 拉取上游 `FFmpeg-Builds/FFmpeg-Builds`（原 `BtbN/FFmpeg-Builds`）的静态 `win64-lgpl` 构建，经 `SHA-256` 校验并实测 `-buildconf` 确认不含 `--enable-gpl` 或 `--enable-nonfree` 后随包分发；
  - 构建期在 `ffmpeg` 可执行文件同目录自动生成伴随声明文件 `THIRD_PARTY_FFMPEG_LGPL.txt`，记录确切版本、不可变发布标签、下载链接及压缩包/二进制 `SHA-256`。
- **对应源码与构建脚本获取**：
  - FFmpeg 官方源码与法律合规说明：<https://ffmpeg.org/legal.html> 与 <https://ffmpeg.org/download.html>
  - 上游可复现 LGPL 构建脚本与发布归档：<https://github.com/FFmpeg-Builds/FFmpeg-Builds>
- **用户可替换性**：桌面端支持在设置页手填自定义本机 `ffmpeg` 绝对路径（优先级高于内置 sidecar），便携版亦可直接替换同目录 `ffmpeg.exe`。

---

## 4. 其它主要开源生态依赖

本项目同时使用了以下遵循宽松开源许可（MIT / Apache-2.0 / BSD / ISC / Zlib 等）的社区框架与库，完整传递依赖版本锁定于 `Cargo.lock` 与 `package-lock.json`：

- **Tauri v2 与 `tauri-plugin-updater`**（MIT / Apache-2.0）：跨平台桌面宿主、安全 IPC 与 minisign 验签更新框架
- **SQLite / `rusqlite`（含 FTS5）**（Public Domain / MIT）：本地解密库读取与独立 `fts.db` 全文检索
- **RustCrypto（`aes` / `cbc` / `hmac` / `pbkdf2` / `sha2` / `md-5` / `zeroize`）**（MIT / Apache-2.0）：离线解密与内存敏感数据擦除
- **`zstd` / `quick-xml` / `rayon`**（MIT / Apache-2.0 / BSD）：Zstandard 解压、XML 解析与并行解密
- **React / TypeScript / Vite / Tailwind CSS / `@tanstack/react-virtual` / `lucide-react`**（MIT / ISC）：桌面端前端与虚拟滚动界面
