# 技术设计：`add-image-emoji`

## 1. 离线表情包密钥（`core-crypto` / `core-key` / `core-media`）

- 在 `crates/core-crypto/src/key.rs` 新增 `EMOTICON_AES_KEY_BYTES = 16`、`OfflineEmoticonKey`（含 `Zeroize`、`zeroize::ZeroizeOnDrop` 与指纹脱敏 `Debug`/`Display`）以及 `KeySet.emoticon_key: Option<OfflineEmoticonKey>`。
- `KeySetJsonRaw` / `KeySetJsonSer` 支持反序列化 32 位十六进制字符串或 `{"aes_key_hex": "..."}` 对象格式，向后兼容既有 JSON。
- `crates/core-key/src/vault.rs` 在 `VaultPayloadSerDe` 中新增向后兼容字段 `emoticon_key`，并提供 `read_vault_metadata_and_media_keys` 同时返回 `VaultOfflineMediaKeys { v2_media_key, emoticon_key }`（保留原 `read_vault_metadata_and_v2_key` 接口）。
- `crates/core-key/src/manual.rs` 与 `external.rs` 支持传入/解析 `emoticon_key`。
- `crates/core-media/src/emoji.rs` 新增 `EmoticonKeySpec::from_offline_key`、`from_key_set` 与 `resolve_and_verify_emoticon_key_with_fallback`：优先使用 `kvcomm` 推导并验证；当无 `kvcomm` 时回退至 `KeySet.emoticon_key`，同样以样本解密魔数头验证通过后方可使用。

## 2. 只读 `emoticon.db` 关联与合并转发子媒体元数据（`core-db` / `core-export`）

- `AccountDbInventory` 新增 `emoticon_db: Option<PathBuf>`（独立字段，不改变 `missing_auxiliary` 既有计数语义），`ShardPaths` 支持扫描 `emoticon.db`。
- `AccountDb` 新增 `lookup_emoticon_by_md5` 与 `list_emoticon_records`：
  - 仅在已打开的只读工作目录副本上执行，带路径越界与符号链接检查；
  - 动态探测候选表情表（如 `kNonStoreEmoticonTable`、`kCustomEmoticonPackage`、`emoticon` 等）与列映射（`md5`、`caption`/`desc`、`width`、`height`、`product_id`、`ext`/`type`）；
  - 仅提取安全展示字段到 `EmoticonRecord`，明确跳过 `cdn_url`、`thumb_url`、`aes_key` 等联网/敏感列。
- `ForwardedItem` 新增可选安全字段 `media_md5`、`thumb_md5`、`data_id`、`file_size`、`media_ext`，由 `extract_recordinfo_items` 从合并转发 `recordinfo` XML 中清洗提取（忽略任何 `http(s)://` URL 与密钥属性）。

## 3. 动态 `WxAM`（`wxgf`）支持与缓存（`core-media` / `cli` / `ci`）

- `WxamOutputFormat` 新增 `Gif` 与 `Webp`；`WxamDecodeOptions` 新增 `animated_output_format`（默认 `Gif`）、`max_frames` 与便捷构造 `for_emoji(ffmpeg_path, thumbnail_path)`。
- 新增 `count_hevc_annex_b_frames` / `is_wxam_animated` 与 `effective_wxam_output_format`：单帧沿用静态格式（`Jpeg`/`Png`），多帧按 `animated_output_format` 输出，不再固定追加 `-frames:v 1`。
- 多帧 `Gif` 采用 `palettegen`/`paletteuse` 两段滤镜并在首尾兼容失败时回退单段输出；`Webp` 配置循环播放并支持在 `AccountMediaCache` 中失败时自动回退至 `Gif` 缓存后缀。
- `scripts/ci/fetch_ffmpeg.py` 在工具链探测时强制校验 `gif` 编码器可用性。

## 4. Tauri 后端与前端大图查看器（`src-tauri` / `src/`）

- `src-tauri/src/setup.rs` 与 `viewer.rs`：
  - 向导与密码保险箱支持录入并脱敏展示 `offline_emoticon_key_hex`（仅显示 8 位 SHA-256 指纹）；
  - 打开会话时读取 `emoticon.db` 索引与 `emoticon_key`，查询/加载消息时补充表情包标题与尺寸；
  - `resolve_viewer_image` 支持根据 `thumb_md5` 与 `record_data_id` 探测主目录及 `Rec/` 子目录媒体，并在表情包解码时启用动态 `WxAM` 选项；
  - 新增 `save_cached_media_as` 命令，通过路径规范化与前缀校验拒绝写入 `xwechat_files`、工作目录根、`db/`、`fts.db`、`vault.dpapi` 等受保护目录。
- 前端新增 `src/components/viewer/ImageLightbox.tsx` 并接入 `MessageBubble.tsx`、`MessageDetailModal.tsx`、`ChatViewerWorkspace.tsx` 与 `SetupWizardPanel.tsx`。
