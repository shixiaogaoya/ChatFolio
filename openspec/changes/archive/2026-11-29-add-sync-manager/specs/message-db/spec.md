# Spec Delta: 增量同步 FTS 联动固定锁序与离线态支持（message-db）

## ADDED Requirements

### Requirement: 增量同步联动 FTS 索引更新与固定双状态锁序
桌面端 `run_incremental_sync` 必须（MUST）支持在数据库增量解密完成后按入参可选联动 `fts.db` 游标增量追加或原子全量重建（`update_fts` / `rebuild_fts`），并通过 `sync:progress` 事件按顺序推送阶段进度（`verifying_vault` → `decrypting_dbs` → `updating_fts` → `completed`）；在获取写锁执行解密前必须（MUST）严格遵守固定加锁顺序：**先获取 `FtsState` 排他锁，再获取 `ViewerState::acquire_write_guard` 排空所有在途浏览与检索只读请求并关闭只读数据库句柄**，从根源防止 AB-BA 死锁与 Windows 文件句柄占用，重入或并发浏览时统一返回脱敏 `ACCOUNT_BUSY`。

#### Scenario: 按固定锁序排空在途检索与浏览句柄后完成增量同步与 FTS 联动
- **WHEN** 账号同时存在在途聊天浏览请求或 `fts.db` 查询且用户触发 `run_incremental_sync`（开启 `update_fts` 或 `rebuild_fts`）
- **THEN** 宿主严格先取得 `FtsState` 排他守卫再通过 `ViewerState::acquire_write_guard` 排空所有在途只读请求并关闭只读句柄，同步期间并发浏览/检索返回 `ACCOUNT_BUSY`，解密完成后联动推进或重建 `fts.db` 并依次推送 `verifying_vault`、`decrypting_dbs`、`updating_fts`、`completed` 进度事件

### Requirement: 源目录不可用离线态的同步概览、FTS 与缓存可用性及导航升级
当账号为离线导入或原始 `xwechat_files` 源目录暂不可用（`source_available: false`）时，桌面端同步管理接口 `get_sync_overview` 必须（MUST）仍允许查看同步概览并给出明确离线提示，且不阻塞用户针对本地已有明文库只读触发 FTS 索引更新/重建及查看/清理媒体缓存；前端必须（MUST）将 `sync`（增量同步）升入 `PRIMARY_NAV`（仅保留 `export` 在 `PLANNED_NAV`），提供包含状态概览、逐库变更列表、FTS 联动摘要与跳转及 `!isDesktopHost()` `wxid_synthetic_*` 合成演示的 `SyncManagerWorkspace`，并在同步或清理完成后经 `workspaceRefreshNonce` 联动刷新下游视图。

#### Scenario: 源目录暂不可用时仍可查看同步概览、触发 FTS 更新与管理缓存，且前端联动刷新
- **WHEN** 某离线导入账号的源目录路径暂不可用（`source_available: false`）时打开增量同步工作台，或在源目录就绪账号完成一键增量同步后切换回聊天/检索视图
- **THEN** `get_sync_overview` 返回 `source_available: false` 与清晰离线状态说明，用户仍可触发本地 `fts.db` 更新及媒体缓存统计清理；同步成功后 `App.tsx` 递增 `workspaceRefreshNonce` 使聊天与检索视图加载最新数据，非桌面浏览器环境仅展示 `wxid_synthetic_*` 合成演示数据
