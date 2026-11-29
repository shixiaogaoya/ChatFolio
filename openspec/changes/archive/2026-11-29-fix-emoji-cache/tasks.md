# 任务清单：fix-emoji-cache

## 1. OpenSpec 规范草案与校验

- [x] 1.1 起草 `openspec/changes/fix-emoji-cache/{.openspec.yaml,proposal.md,design.md,tasks.md}` 及两份增量 spec（`specs/{media-decode,message-db}/spec.md`，仅含 `## ADDED Requirements` 且不含 `## Purpose`），运行 `npx --yes @fission-ai/openspec validate fix-emoji-cache --strict --no-interactive` 确认 0 错误
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `fix-emoji-cache` 切片状态与链接，并通过全量 OpenSpec 严格校验

## 2. `crates/core-media` 微信 4.x 表情离线解密与分层解码

- [x] 2.1 在 `crates/core-media/Cargo.toml` 启用 workspace 已有 `cbc` 依赖，在 `error.rs` 补充脱敏表情密钥/CBC 解密错误语义（不破坏既有枚举公开兼容性）
- [x] 2.2 实现 `EmoticonKeySpec`（`Zeroize + ZeroizeOnDrop`、脱敏 `Debug` 与 `redacted_tag()`、`derive_candidates_from_code` 计算 `md5(f"{code}{wxid}EMOTICON")` 16B 原摘要与前 16 ASCII 十六进制字符候选、样本绑定摘要）、`decrypt_emoticon_bytes`（`AES-128-CBC`、`key = IV`、`PKCS7` 去填充）与 `resolve_and_verify_emoticon_key`（经 `PNG/GIF/JPEG/WEBP/BMP/WxAM` 魔数头验真），并在 `lib.rs` 导出
- [x] 2.3 在 `AccountMediaCache` 实现分层表情缓存解码入口 `decode_emoji_bytes_cached`（`media-cache/` 复用 → 明文魔数直存 → `wxgf` 交 WxAM → V2 → `AES-128-CBC` → V1 XOR），补全合成加密样本（16B 原摘要/ASCII hex 双候选、错误密钥拒绝、`wxgf` 降级、`V2`/`V1` 兼容与缓存去重）单元测试并通过 `cargo test -p memotrace-core-media`

## 3. `crates/core-db` 表情 XML/`packed_hints` MD5 兼容提取

- [x] 3.1 在 `crates/core-db/src/parser.rs` 扩展 `PackedInfoHints` 增加 `md5_candidates: Vec<String>`（规范化小写 32 位 hex 并去重），并将 `packed_hints` 接入 `parse_emoji_xml`（按 `md5` → `MD5` → `androidmd5` → `packed_hints.md5_candidates` 优先级提取并规范化，仅生成本地缓存索引键，绝不提取或保留 CDN URL）
- [x] 3.2 在 `crates/core-db` 补充合成单元测试覆盖小写 `md5`、大写 `MD5`、`androidmd5`、`packed_hints` 兜底及忽略 CDN URL 约束，通过 `cargo test -p memotrace-core-db`

## 4. `src-tauri` 4.x 表情分层探测、`Thumb` 降级与前端真实原因展示

- [x] 4.1 在 `src-tauri/src/viewer.rs` 为 `ViewerSession`/`SessionHandle` 增加 `verified_emoticon_key: Option<EmoticonKeySpec>` 缓存；将表情探测升级为返回 `(original_path, thumb_path)`，覆盖 `business/emoticon/{Persist,Thumb}`、`emoticon/{Persist,Thumb}`、`cache/<YYYY-MM>/Emoticon`、`cache/Emoticon`（含 `<md5[0..2]>/<md5>` 分桶）及旧版 3.x 目录，强制通过 `verify_existing_file_within_root` 防路径穿越与符号链接/重解析点逃逸
- [x] 4.2 在 `src-tauri/src/viewer.rs` 将 `kind == ViewerImageKind::Emoji` 接入 `decode_emoji_bytes_cached` 与会话 `EmoticonKeySpec` 验真缓存，确保 `Persist` 为 `wxgf` 且无 `ffmpeg` 时诚实返回 `fallback_thumbnail` 并自动解码加密 `Thumb` 缩略图；在 `src-tauri` 补充单元测试（4.x 分桶 `Persist`/`Thumb`、`cache/<YYYY-MM>/Emoticon`、AES-128-CBC 解码、`wxgf` 降级解码 `Thumb` 及符号链接逃逸拦截），通过 `cargo test -p memotrace-app`
- [x] 4.3 更新 `src/components/viewer/MessageBubble.tsx`、`MessageCardView.tsx` 与 `src/lib/syntheticViewerDemo.ts`：自定义表情在正常解码与带缩略图的 `fallback_thumbnail` 状态均优先显示解码图，无可用图时在占位卡片展示真实 `fallback_reason`；通过 `npm run typecheck` 与 `npm run build`

## 5. 本地全量门禁与真机人工验收

- [x] 5.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [ ] 5.2 在 Windows 桌面窗口实测微信 4.x 自定义表情加载与降级展示（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 5 节检查（真机未实测项按项目留痕规范如实保留未勾选状态）后，执行 `npx --yes @fission-ai/openspec archive fix-emoji-cache` 归档并合入主规范。
