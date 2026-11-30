# 任务清单：add-ffmpeg-ci

## 1. OpenSpec 规范草案与索引同步

- [x] 1.1 起草 `openspec/changes/add-ffmpeg-ci/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与增量 `specs/media-decode/spec.md`（仅含 `## ADDED Requirements`，遵守中文规范与五条红线），并通过 `npx --yes @fission-ai/openspec validate add-ffmpeg-ci --strict --no-interactive`
- [x] 1.2 同步更新 `openspec/README.md` 中 `add-ffmpeg-ci` 切片链接与状态，并通过全量 OpenSpec 严格校验

## 2. 不可变 LGPL FFmpeg 清单、CI 获取脚本与叠加配置

- [x] 2.1 查询上游 `FFmpeg-Builds/FFmpeg-Builds`（原 `BtbN/FFmpeg-Builds`）长期保留的月末不可变标签 `autobuild-2026-10-31-12-59` 与官方 `checksums.sha256`，生成 `scripts/ci/ffmpeg-manifest.json`（禁止滚动 `latest`、GPL 或 `-shared` 资产）
- [x] 2.2 实现纯 Python 3 标准库脚本 `scripts/ci/fetch_ffmpeg.py`（支持 `--manifest`、`--verify-manifest`、`--local-archive`、`--output`、`--verify-lgpl`、`--skip-download-if-valid`，含流式校验、zip-slip 防护、原子替换、失败清理与同目录 `THIRD_PARTY_FFMPEG_LGPL.txt` 生成）
- [x] 2.3 编写离线单测 `scripts/ci/test_fetch_ffmpeg.py`（合成临时 ZIP 与 mock 脚本覆盖清单校验、正常提取与 SHA-256 校验、篡改拦截、zip-slip 防护、LGPL 放行与 GPL/nonfree 拦截）并通过 `python -m unittest discover -s scripts/ci -p "test_*.py" -v`
- [x] 2.4 新增独立叠加配置 `src-tauri/tauri.ffmpeg.conf.json`（仅声明 `bundle.externalBin = ["binaries/ffmpeg"]`，不改基础 `src-tauri/tauri.conf.json`），并更新 `.github/workflows/ci.yml` 增加 `fetch_ffmpeg.py --verify-manifest` 与 `src-tauri/tauri.*.conf.json` 路径过滤

## 3. 桌面宿主运行期 Sidecar 解析与 DTO 扩展（`src-tauri`）

- [x] 3.1 新建 `src-tauri/src/ffmpeg.rs` 实现 `FfmpegSource`、`EffectiveFfmpeg`、`resolve_effective_ffmpeg` 与 `resolve_effective_ffmpeg_with_exe_dir`（`Custom > Sidecar > None`、复用 `config.rs` 路径与微信源目录防御、`fs::symlink_metadata` 拒绝符号链接与目录），并在 `src-tauri/src/lib.rs` 导出
- [x] 3.2 在 `src-tauri/src/viewer.rs`、`export.rs` 与 `commands.rs` 接入 `resolve_effective_ffmpeg` 并扩展向后兼容字段（`AppShellStatus.ffmpeg_source` / `ffmpeg_available`、`ViewerAccountContextDto.ffmpeg_source` 与一致的 `has_ffmpeg_configured`），补充离线单测并通过 `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test -p memotrace-app`

## 4. 前端状态徽标与兼容展示（`src/`）

- [x] 4.1 更新 `src/lib/tauri.ts`、`src/lib/syntheticViewerDemo.ts`、`src/App.tsx`、`src/components/viewer/MessageStreamPane.tsx` 与 `src/components/viewer/MessageDetailModal.tsx`，按 `ffmpeg_source`（缺省向后兼容）展示自定义路径、内置 LGPL sidecar 与降级缩略图状态，并通过 `npm run typecheck` 与 `npm run build`

## 5. 本地全量门禁与需真实环境实测项

- [x] 5.1 本地执行全量门禁：`npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`npm run typecheck`、`npm run build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor`
- [x] 5.2 在真实 GitHub Actions Windows runner 上运行 `fetch_ffmpeg.py --verify-lgpl` 拉取真实不可变 LGPL `ffmpeg.exe` 并验证 `tauri build --config src-tauri/tauri.ffmpeg.conf.json` 打包产物（已实测留痕：GitHub Actions `Release Windows` `dry_run` Run `46370118195` 在 `windows-latest` 成功完成 `fetch_ffmpeg.py --verify-lgpl`、动态叠加配置与 `tauri build` 打包；随包提取 `ffmpeg.exe` 已在本机实测纯 LGPL 合规且 `binary_sha256 = 04d0c351e53dde1cc45ba437c28d20a0b382df2798999def5d4110e23d74e62c` 已回填 `ffmpeg-manifest.json`）
- [ ] 5.3 在 Windows 桌面安装包含内置 LGPL `ffmpeg` sidecar 的产物，留空 `ffmpeg_path` 实测真实微信 4.x WxAM 原图浏览与导出解帧（待实测留痕：需真实打包与 Windows 真机人工验收）

## Workflow follow-up

- 待第 1–4 节与 5.1 全量本地门禁通过且独立审查 `LGTM` 后（5.2–5.3 真机/CI 实测项按项目留痕规范如实保留未勾选状态），再执行 `npx --yes @fission-ai/openspec archive add-ffmpeg-ci` 归档合入主规范。
