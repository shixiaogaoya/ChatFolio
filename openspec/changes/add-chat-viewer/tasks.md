# 任务清单：add-chat-viewer

## 1. OpenSpec 规范与索引同步

- [x] 1.1 复核 `openspec/changes/add-chat-viewer/{.openspec.yaml,proposal.md,design.md,tasks.md}` 及 `specs/{message-db,media-decode}/spec.md`（不设 `skip_specs: true`，delta spec 不含 `## Purpose`），确保 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive` 通过
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `add-chat-viewer` 的状态与链接，并通过 OpenSpec 严格校验

## 2. 核心层最小扩展与单元测试（`crates/`）

- [x] 2.1 `crates/core-db`：在 `AccountDb` 内引入 `Arc<Mutex<ShardHandleCache>>` 复用只读 `Connection`、`TableSchema` 与 `name2id` 并暴露 `close_connections()` 显式释放接口；将 `resolve_hardlink_by_md5` 与 `read_voice_silk_blob` 改为 SQL `WHERE` 条件下推，新增多候选 `resolve_hardlinks_by_md5`、安全边界内 `probe_local_thumbnail_by_md5` 及 `ChatSession.last_message_preview` 可选读取；补全合成库单元测试并通过 `cargo test -p memotrace-core-db`
- [x] 2.2 `crates/core-key`：新增 `read_vault_metadata_and_v2_key` 只读解封辅助（仅返回 `VaultMetadata` 与可选 `Option<OfflineV2MediaKey>`，复用 `Zeroize + ZeroizeOnDrop` 内存保护，不暴露数据库主密钥且不触发源库校验删除）；补全单元测试并通过 `cargo test -p memotrace-core-key`
- [x] 2.3 `crates/core-media`：在 `AccountMediaCache` 新增严格白名单校验的 `read_cached_bytes(cache_key)`（仅允许 `<64位小写hex>.<jpg|png|gif|webp|bmp|wav>` 并返回对应 MIME 类型，拦截路径分隔符、`..` 与非白名单后缀）；补全单元测试并通过 `cargo test -p memotrace-core-media`

## 3. Tauri v2 浏览 IPC、句柄生命周期与单元测试（`src-tauri/`）

- [x] 3.1 新增 `src-tauri/src/error.rs` 抽取公共 `AppError { code, message, hint }`（保留 `SetupErrorDto` 兼容别名并补充 `ACCOUNT_NOT_ACTIVE`、`DECRYPTED_DB_MISSING`、`ACCOUNT_BUSY`、`SESSION_NOT_FOUND`、`MEDIA_ERROR`、`MEDIA_NOT_FOUND`）；在 `src-tauri/src/config.rs` 新增可选向后兼容字段 `ffmpeg_path: Option<String>` 及路径校验单测，并保持 `save_global_config` 的 `Result<GlobalConfig, String>` 既有返回签名；在 `src-tauri/tauri.conf.json` 的 CSP 补充 `media-src 'self' blob: data:`（不启用 `assetProtocol`）
- [x] 3.2 实现 `src-tauri/src/viewer.rs`：定义脱敏 `ViewerMessageDto` 与 16 分支内部标签 `ViewerMessageContentDto`（彻底剥离 `aes_key`）；实现短持锁 `ViewerState`（含按账号 `busy_accounts`/`active_readers`/`Condvar` 与 RAII `AccountReadGuard`/`AccountWriteGuard`）及无外部依赖 `DecodeConcurrencyGuard`（`Mutex`+`Condvar`，默认上限 3）；实现全部 9 个浏览与受控媒体命令（含 `ResolveViewerImageInput.variant: "thumb" | "original"`、V2 `kvcomm`→`vault.dpapi` 样本验真缓存、WxAM `FallbackThumbnail` 缩略图解码、SILK→WAV 进程内直转与 `tauri::ipc::Response` 二进制响应），在 `commands.rs` 与 `lib.rs` 注册全部 `spawn_blocking` 命令，并在 `run_initial_decrypt`（全程持有 `AccountWriteGuard`）、`switch_active_account` 与配置变化时的 `save_global_config` 接入排空与释放钩子
- [x] 3.3 在 `src-tauri` 补全基于 `memotrace_core_db::synthetic` 与 `tempfile` 的单元测试（覆盖跨分片倒序分页、`ViewerMessageDto` 序列化零 `aes_key` 泄漏断言、无激活账号/缺库脱敏错误、非法缓存键拦截、`variant = "thumb" | "original"` 与离线 V2 / WxAM 降级、SILK→WAV 缓存去重、`DecodeConcurrencyGuard` 并发上限，以及“在途只读请求排空 + 解密期间并发浏览与重入解密立即返回 `ACCOUNT_BUSY` + 解密后原子替换明文库无 Windows 文件锁冲突”），通过 `cargo test -p memotrace-app`

## 4. React 三栏聊天浏览界面与浏览器预览模式（`src/` & `package.json`）

- [x] 4.1 在 `package.json` 引入 `@tanstack/react-virtual`；扩展 `src/lib/tauri.ts` 严格 1:1 对齐 `ViewerMessageDto` / 16 分支 `ViewerMessageContentDto` 与全部 9 个浏览/媒体 IPC（二进制命令使用 `invoke<ArrayBuffer>` 配合 MIME/头像魔数头嗅探构造 `Blob URL`）、实现有界 `BlobUrlPool`（切换会话/账号及组件卸载时 `URL.revokeObjectURL`）与前端并发限流队列（默认上限 4，切换会话/账号丢弃过期请求），并扩展 `!isDesktopHost()` 浏览器预览模式的 `wxid_synthetic_*` 覆盖全部 16 种消息类型合成演示数据（含多层合并转发、缩略图/原图与 `FallbackThumbnail` 降级示例及合成短 WAV），通过 `npm run typecheck`
- [x] 4.2 新增 `src/components/viewer/` 组件族（`ChatViewerWorkspace`、`SessionListPane`、`MessageStreamPane`、`MessageBubble`、`MessageCardView`、`MessageDetailModal`），实现三栏会话搜索、虚拟滚动动态高度测量与向上翻页 Scroll Anchoring、全部 16 种 `ViewerMessageContentDto` 只读渲染、`MergedForward` 递归展开与深度截断提示、图片消息流默认 `"thumb"` 懒解码与大图预览升级 `"original"`/降级原因提示、单实例 SILK→WAV 互斥播放以及无激活账号/`ACCOUNT_BUSY` 状态引导
- [x] 4.3 更新 `src/App.tsx` 将“聊天浏览（`chat`）”迁入主导航并在激活时将右侧 `main` 切换为全宽全高 `overflow-hidden` 容器（去除 `p-6` 与 `max-w-4xl` 避免双滚动条），在前端构建中验证通过 `npm run build`

## 5. 本地静态门禁、红线审计与全量单测

- [x] 5.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过

## 6. Windows 本机桌面窗口与真实/合成库实测

- [x] 6.1 【需 Windows 桌面窗口实测，未实测不得勾选】启动 Tauri 桌面窗口（`npm run tauri dev` 或构建产物），使用合成库或本机已解密微信库实测三栏全宽布局无双滚动条、会话本地搜索、跨分片向上翻页 Scroll Anchoring、16 种富消息与多层 `MergedForward` 递归展开、本地头像与 V1/V2 图片分级懒解码（消息流 `"thumb"` → 大图预览 `"original"`）、未配 `ffmpeg` 时 WxAM `FallbackThumbnail` 诚实降级、可选本机 `ffmpeg_path` 解帧及 SILK→WAV 单实例互斥播放
- [ ] 6.2 【需 Windows 本机句柄锁实测，未实测不得勾选】在桌面窗口打开聊天浏览并加载会话与媒体后，连续执行切换激活账号与重跑 `run_initial_decrypt` 更新明文库，确认解密期间浏览提示 `ACCOUNT_BUSY`、无 Windows 文件句柄锁报错、旧音频播放与 `Blob URL` 均已清理且新数据正常刷新

## Workflow follow-up

- 验收通过并完成第 6 节本机实测（或按项目留痕规范记录未实测项）后，执行 `npx --yes @fission-ai/openspec archive add-chat-viewer` 归档并合入主规范。
