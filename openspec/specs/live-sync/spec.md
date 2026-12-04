# live-sync Specification

## Purpose

定义微信 PC 4.x 本机账号的被动只读监听、防抖单飞、非侵入式瞬时切换与延迟 FTS 合并以及前端聊天界面无感增量刷新契约，使微信收到新消息后桌面端能够低干扰自动同步并即时展示，同时严格遵守只读、零进程注入与核心层零联网红线。

## Requirements

### Requirement: 全局实时同步默认开启配置与账号适用性自动判定
`GlobalConfig` MUST 新增向后兼容持久化字段 `live_sync_enabled: bool`（缺省反序列化为 `true`）；应用启动、切换激活账号或切换工作区时 MUST 自动评估目标账号资格：仅具备 `vault.dpapi`、非 `OfflineDirectory`、非 `plaintext_import`、源 `db_storage` 存在且通过重叠校验的本机账号自动进入 `watching`，否则切入 `unsupported_source` 或 `source_unavailable`；暂停或切号时 MUST 停止旧监听并清零内存密钥缓存。

#### Scenario: 本机账号启动后自动开启监听并支持一键暂停持久化
- **WHEN** 已绑定本机活跃 `db_storage` 的账号启动应用（含缺省字段的旧版 `config.json`），随后用户点击一键暂停实时同步并重启加载配置
- **THEN** 启动阶段自动进入 `watching` 状态开始监听；点击暂停后状态切为 `paused`、停止监听并立即清零内存密钥缓存，配置持久保存为 `live_sync_enabled: false`

#### Scenario: 离线备份或明文直导账号自动识别为不支持实时同步
- **WHEN** 当前激活账号来源于 `OfflineDirectory` 或 `plaintext_import`，或从本机账号切换至此类账号
- **THEN** 实时同步管理器立即停止原监听与擦除旧缓存，并将目标账号状态置为 `unsupported_source` 且不启动无效文件监听

### Requirement: 核心聊天库只读监听、防抖单飞与并发退避引擎
桌面宿主 MUST 通过文件系统监听结合轻量元数据兜底轮询监听本机账号 `db_storage` 下核心聊天库（`session`、`message_*`、`contact`、`hardlink`、`media_*`）及同名 `-wal` 变化，经防抖合并与单飞调度后在写锁外准备增量（启用 `allow_missing_keys` 放行已知分片并上报 `missing_key_dbs`）；遇 `SourceModifiedDuringDecrypt` MUST 有界指数退避重试，全程保持微信源目录只读与零网络。

#### Scenario: 连发写入触发防抖退避并妥善处理 Per-DB 新分片缺失密钥
- **WHEN** 微信连续向 `message_0.db-wal` 追加多条新消息帧，且目录中出现一条尚未扫 Key 的新分片 `message_2.db`
- **THEN** 监听层合并连发写入为单次受控同步并在遇并发写冲突时自动退避重试，已知分片正常完成增量落盘而新分片被记入 `needs_rescan` 提示，微信源目录全程保持未写入状态

### Requirement: 非侵入瞬时切换守卫与延迟合并 FTS 后台追平
实时同步提交阶段 MUST 使用不销毁 `video_streams` 令牌的非侵入切换守卫；若同账号正被手动同步、初始化解密或缓存清理占用（`ACCOUNT_BUSY`）则 MUST 自动让步延后；提交成功后立即失效旧只读 DB 会话并推送脱敏事件 `sync:live-updated`；`fts.db` 更新 MUST 与即时上屏解耦，通过延迟合并定时器在静默窗口后异步增量追平（遇并发忙碌时安全延期）。

#### Scenario: 后台实时同步不中断本地视频播放且延后追平 FTS 索引
- **WHEN** 用户正在聊天浏览中播放本地视频且后台触发实时同步提交，随后进入静默窗口
- **THEN** 提交瞬时切库保留既有视频流令牌而不打断播放，前端立即收到 `sync:live-updated` 上屏新消息，静默窗口结束后才在后台触发增量 `fts.db` 追平

### Requirement: 实时同步控制 IPC 与前端聊天界面无感增量刷新
桌面宿主 MUST 暴露 `get_live_sync_status`、`set_live_sync_enabled` 与 `trigger_live_sync_now` 命令及 `sync:live-status` / `sync:live-updated` 事件（严禁含明文密钥）；主导航与工作台 MUST 整合为「同步管理」（顶部总控卡含开关、状态及次级「立即全库同步」与异常修复），聊天浏览界面不展示同步状态与暂停控件，仅在收到 `sync:live-updated` 时静默原地刷新会话列表（结合 `unread_count` 对账未读标记）并按尾游标去重追加消息，保留媒体池与语音/弹窗不中断，按底部贴近态滚底或浮现新消息提示；非桌面预览 MUST 降级为 `wxid_synthetic_*` 合成状态。

#### Scenario: 聊天界面无感追加新消息并在翻看历史时保持视口锚点
- **WHEN** 用户正处于底部或向上翻看历史消息（同时播放语音或打开灯箱）期间收到 `sync:live-updated` 推送
- **THEN** 会话列表原地刷新摘要且不清空媒体缓存或中断语音/弹窗；处于底部时新消息自动上屏滚底，翻看历史时保持当前视口位置并显示「↓ 有 N 条新消息」跳转提示
#### Scenario: 纯浏览器预览模式安全降级为合成实时状态
- **WHEN** 在 `!isDesktopHost()` 纯浏览器环境打开聊天浏览与同步管理工作台
- **THEN** 「同步管理」页面与模拟新消息演示仅基于 `wxid_synthetic_*` 数据运行，零网络且不访问真实文件系统
