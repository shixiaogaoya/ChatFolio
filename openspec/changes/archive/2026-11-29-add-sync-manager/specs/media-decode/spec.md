# Spec Delta: 账号媒体缓存只读统计与安全清理（media-decode）

## ADDED Requirements

### Requirement: 账号媒体缓存只读分类统计
`AccountMediaCache` 必须（MUST）提供只读统计方法 `inspect_stats`，按图片、语音、临时残余文件与其它文件分类统计 `<workspace_dir>/accounts/<account_id>/media-cache/` 下的文件数与总字节数并返回 `MediaCacheStats`；当目标 `media-cache/` 目录尚不存在时，必须（MUST）安全返回 `exists: false` 与全 0 统计且严禁强行创建目录；同时提供 `memotrace-cli decode-media --cache-stats` 与桌面端 `get_media_cache_stats` 查询入口。

#### Scenario: 对不存在或包含多类缓存文件的目录执行只读统计
- **WHEN** 对尚未生成 `media-cache/` 目录的新账号，或包含已解码图片、WAV 语音与 `.tmp` 文件的账号调用 `AccountMediaCache::inspect_stats`（或 `memotrace-cli decode-media --cache-stats`）
- **THEN** 目录不存在时返回 `exists: false` 且全部计数和字节数为 0 且不创建目录；存在缓存文件时精确返回分类文件数与占用字节数

### Requirement: 账号媒体缓存安全清理、符号链接隔离与写守卫防竞争
`AccountMediaCache` 必须（MUST）提供 `clean_cache`（支持 `scope: All | ImagesOnly | AudioOnly | TempFilesOnly`、`older_than_days`、`dry_run`，返回 `MediaCacheCleanReport`）；清理与统计必须（MUST）仅遍历 `cache_dir` 顶层条目，逐项 `fs::symlink_metadata` 跳过符号链接与子目录（计入 `skipped_files`）并二次规范化校验位于 `cache_dir` 内，绝不触碰 `xwechat_files`、`db/`、`vault.dpapi` 与 `fts.db`。桌面端执行 `clean_media_cache` 前必须（MUST）获取 `ViewerState::acquire_write_guard` 防竞争；CLI 需提供 `memotrace-cli decode-media --cache-clean <all|images|audio|temp> [--dry-run]`。

#### Scenario: 按范围与天数预演/执行清理并拦截符号链接、子目录及并发读取竞争
- **WHEN** 在包含目标缓存文件、符号链接、子目录及相邻 `db/`/`fts.db` 的工作区目录中调用 `clean_cache`（分别覆盖 `dry_run = true` 与实际按类型/天数清理）或在桌面端调用 `clean_media_cache`
- **THEN** `dry_run` 仅返回 `matched_files` 与 `matched_bytes` 而不删除文件；真实清理仅删除 `cache_dir` 顶层符合条件且经二次规范化校验位于 `cache_dir` 内部的常规文件，符号链接与子目录被安全跳过并计入 `skipped_files`，外部文件及 `db/`/`vault.dpapi`/`fts.db`/`xwechat_files` 均完好无损，且桌面端清理前已通过 `ViewerState::acquire_write_guard` 排空在途懒解码与读取请求
