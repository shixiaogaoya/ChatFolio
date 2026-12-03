# 任务清单：add-live-sync

## 1. OpenSpec 规范对齐与索引同步

- [x] 1.1 在实施完成后更新 `openspec/README.md` 与根 `README.md` 中 `add-live-sync` 状态与功能说明，并运行 `npx --yes @fission-ai/openspec validate add-live-sync --strict --no-interactive` 确认 0 错误

## 2. `src-tauri` 配置默认开启与非侵入切换守卫

- [x] 2.1 在 `src-tauri/src/config.rs` 为 `GlobalConfig` 新增向后兼容字段 `live_sync_enabled: bool`（默认 `true`），补充旧版 `config.json` 缺省解析及保存往返单测，验证 `cargo test -p chatfolio-app` 通过
- [x] 2.2 在 `src-tauri/src/viewer.rs` 新增保活 `video_streams` 的 `try_acquire_live_swap_guard`（遇 `busy_accounts` 让步返回 `Ok(None)`，否则排空在途读并仅关闭 `ViewerSession` 连接），补充并发单测验证视频流令牌不被销毁且在 `ACCOUNT_BUSY` 下安全让步，通过 `cargo test -p chatfolio-app`

## 3. `src-tauri` 实时监听引擎、IPC 与生命周期集成

- [x] 3.1 仅在 `src-tauri/Cargo.toml` 引入 `notify` 依赖（确保 `crates/core-*` 零新增依赖），实现 `src-tauri/src/live_sync.rs`：`evaluate_live_sync_eligibility` 账号资格判定、`RecommendedWatcher` + 轻量元数据兜底轮询、核心库路径过滤、防抖单飞与 `SourceModifiedDuringDecrypt` 指数退避、`LiveSyncSessionCache`（持有 `DerivedDbKeyCache`，暂停/切号/退出即擦除）、`allow_missing_keys` 容错上报 `needs_rescan` 及静默窗口延迟合并 FTS 后台追平
- [x] 3.2 在 `src-tauri/src/{commands.rs, lib.rs, setup.rs, sync.rs}` 注册 `get_live_sync_status`、`set_live_sync_enabled`、`trigger_live_sync_now` 命令与 `sync:live-status` / `sync:live-updated` 事件，并在 `.setup`、`switch_active_account`、`save_global_config`、`run_initial_decrypt`、`run_incremental_sync` 与 `RunEvent::Exit` 联动生命周期；补充集成单测验证状态机转换、连发退避、新分片 `needs_rescan` 与延迟 FTS 追平，通过 `cargo test -p chatfolio-app`

## 4. `src/` 前端无感增量刷新与一键暂停界面

- [x] 4.1 扩展 `src/lib/tauri.ts` 与前端合成演示模块，对齐 `LiveSyncStatusDto`、`LiveSyncUpdatedEventDto`、3 个 IPC 命令与 `sync:live-status` / `sync:live-updated` 事件监听，提供 `!isDesktopHost()` 下的 `wxid_synthetic_*` 合成状态切换与模拟新消息演示
- [x] 4.2 更新 `src/App.tsx`、`src/components/sync/SyncManagerWorkspace.tsx`、`src/components/viewer/ChatViewerWorkspace.tsx`、`MessageStreamPane.tsx` 与 `SessionListPane.tsx`：将侧边栏与工作台「增量同步」更名为「同步管理」，顶部重构为实时同步总控卡与次级「立即全库同步」按钮（保留强制全量重解、FTS 重建与缓存清理）；在聊天页顶栏提供轻量状态胶囊、一键暂停及异常点击直跳「同步管理」；收到 `sync:live-updated` 时原地刷新会话列表、按尾游标去重追加当前会话新消息（保留媒体池、语音播放与灯箱/视频/详情弹窗不中断，遇短时 `ACCOUNT_BUSY` 静默退避重试），结合 `isNearBottom` 实现自动滚底或「↓ 有 N 条新消息」提示及新媒体短时延迟重试，验证 `npm run typecheck` 与 `npm run build` 通过

## 5. 本地门禁校验与真机人工验收

- [x] 5.1 运行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p chatfolio-cli -- doctor` 全部通过
- [ ] 5.2 在 Windows 桌面端开启微信 PC 4.x 实测收发文字/图片/语音/表情消息自动同步上屏、保持视频/语音播放不中断、翻看历史提示条、一键暂停恢复及新分片提示（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 5 节检查（真机未实测项如实保留 `[ ]` 留痕）后，执行 `npx --yes @fission-ai/openspec archive add-live-sync` 归档并合入主规范。
