# 任务清单：add-chat-stats

## 1. OpenSpec 规范定义
- [x] 完成 `add-chat-stats` 的 `proposal.md`、`design.md`、`specs/analytics/spec.md` 与 `tasks.md` 并通过严格校验

## 2. 纯离线统计引擎（`core-db`）
- [x] 在 `crates/core-db/src/analytics.rs` 实现 `compute_chat_stats`、24×7 热力图、连续聊天天数、月度趋势、联系人/群成员排行、16 类媒体分布与本地中文分词词云
- [x] 在 `crates/core-db/src/lib.rs` 导出 `analytics` 模块并在 `crates/core-db/tests/analytics_tests.rs` 编写全场景集成测试

## 3. CLI 与桌面端 IPC
- [x] 新增 `crates/cli/src/cmd_stats.rs` 并在 `main.rs` 注册 `stats` 子命令（含 `--demo` 与 `--json`），在 `crates/cli/tests/cli_e2e.rs` 补充端到端测试
- [x] 新增 `src-tauri/src/analytics.rs`，注册 `get_chat_stats` `spawn_blocking` 命令并覆盖写守卫互斥测试

## 4. 前端数据洞察工作台
- [x] 更新 `src/lib/tauri.ts` 与新建 `src/lib/syntheticStatsDemo.ts`（仅 `wxid_synthetic_*`）
- [x] 新建 `src/components/analytics/ChatStatsWorkspace.tsx` 并将 `stats`（数据洞察）接入 `src/App.tsx` 主导航

## 5. 全量门禁验证
- [x] 完成 OpenSpec 严格校验、红线审计、`scripts/ci` 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 在 Windows 桌面端加载真实已解密账号验证数据洞察视图的筛选切换、热力图与词云交互响应速度
