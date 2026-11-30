# 任务清单：fix-viewer-ux

## 1. OpenSpec 规范与索引

- [x] 1.1 起草 `openspec/changes/fix-viewer-ux/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与增量 `specs/message-db/spec.md`，通过 `npx --yes @fission-ai/openspec validate fix-viewer-ux --strict --no-interactive`

## 2. 媒体二进制 IPC 与 CSP 修复

- [x] 2.1 更新 `src-tauri/tauri.conf.json` CSP 放行 `connect-src 'self' ipc: http://ipc.localhost`
- [x] 2.2 在 `src/lib/tauri.ts` 实现 `normalizeBinaryResponse` 并在 `getContactAvatar`、`readCachedMedia` 与 `BlobUrlPool.setBytes` 中接入兼容转换

## 3. 折叠群聊识别与前端收纳

- [x] 3.1 扩展 `core-db`（`CONTACT_FLAG_FOLDED`、`ContactInfo.flag`、`ChatSession.is_folded`、`@placeholder_` 过滤）与 `src-tauri/src/viewer.rs`（`ViewerSessionDto.is_folded`）并补充单元测试
- [x] 3.2 更新 `src/lib/tauri.ts`、`src/lib/syntheticViewerDemo.ts` 与 `src/components/viewer/SessionListPane.tsx` 实现「折叠的聊天」分组收纳、展开与搜索平铺

## 4. 导出默认目录与界面文案精简

- [x] 4.1 在 `src-tauri/src/commands.rs` 与 `lib.rs` 新增并注册 `get_default_export_dir`，在 `ExportWorkspace.tsx` 接入下载默认目录填充与格式切换联动
- [x] 4.2 精简 `App.tsx` 与引导/浏览/检索/同步/导出/设置/更新器组件用户可见文案，去除开发术语与多余状态页，设置页移至末位

## 5. 全量验证与真机验收留痕

- [x] 5.1 完成 `cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`npm run build`、红线审计、CI Python 单测、OpenSpec 全量严格校验及浏览器交互验收
- [ ] 5.2 在 Windows 真机安装 `v0.1.0-rc.2` 验证图片、头像、表情与语音实际渲染效果及「折叠的聊天」分组收纳与微信客户端一致（需真机人工验收）
