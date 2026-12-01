# 任务清单：`add-image-emoji`

## 1. 离线表情包密钥兜底（`core-crypto` / `core-key` / `core-media`）
- [x] 在 `crates/core-crypto/src/key.rs` 新增 `EMOTICON_AES_KEY_BYTES`、`OfflineEmoticonKey` 与 `KeySet.emoticon_key`（含 JSON 兼容序列化、`Zeroize` 与指纹脱敏）及单测
- [x] 在 `crates/core-key/src/{vault.rs, manual.rs, external.rs}` 接入 `emoticon_key` 的保险箱持久化、手动导入与外部协议解析并补充集成测试
- [x] 在 `crates/core-media/src/emoji.rs` 实现 `resolve_and_verify_emoticon_key_with_fallback`（`kvcomm` 优先，离线 `KeySet` 兜底并过样本头校验）及单测

## 2. 动态 `WxAM` 与构建期 FFmpeg 校验（`core-media` / `cli` / `core-export` / `ci`）
- [x] 在 `crates/core-media/src/{wxam.rs, cache.rs}` 实现多帧 HEVC Annex-B 识别、`Gif` / `Webp` 输出与 `Webp -> Gif` 自动回退缓存，使用 mock `ffmpeg` 覆盖静态/动态/回退单测
- [x] 更新 `crates/cli/src/cmd_decode_media.rs` 与 `crates/core-export/src/assets.rs` 支持动态表情导出及 `emoticon.db` 关联
- [x] 更新 `scripts/ci/fetch_ffmpeg.py` 与 `scripts/ci/test_fetch_ffmpeg.py` 强制校验 `gif` 编码器存在

## 3. 只读 `emoticon.db` 与合并转发子媒体元数据（`core-db`）
- [x] 在 `crates/core-db/src/{schema.rs, reader.rs}` 接入只读 `emoticon.db` 发现、`lookup_emoticon_by_md5` 与 `list_emoticon_records`（跳过外链 URL 与密钥列）
- [x] 在 `crates/core-db/src/{model.rs, parser.rs, fts.rs, synthetic.rs}` 为 `ForwardedItem` 新增清洗后的子媒体元数据字段并补充单测

## 4. 后端命令、前端灯箱查看器与整体验收（`src-tauri` / `src/`）
- [x] 在 `src-tauri/src/{setup.rs, viewer.rs, export.rs, commands.rs, lib.rs}` 打通离线表情密钥配置、`emoticon.db` 信息补充、动态表情与转发子媒体解析及 `save_cached_media_as`
- [x] 新增 `src/components/viewer/ImageLightbox.tsx` 并更新 `MessageBubble.tsx`、`MessageDetailModal.tsx`、`ChatViewerWorkspace.tsx`、`SetupWizardPanel.tsx`、`viewerUtils.ts`、`tauri.ts` 与 `syntheticViewerDemo.ts`
- [x] 运行 OpenSpec 校验、红线审计、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用本地真实微信 PC 4.x `xwechat_files` 数据验证静态/动态 `WxAM`、离线表情密钥导入、`emoticon.db` 元数据与合并转发大图查看
