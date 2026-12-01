## Purpose

规范 `message-db` 在 `source_account_dir` 规范化安全边界内只读探测本地视频文件（及缩略图）与文件附件的能力。

## ADDED Requirements

### Requirement: Read-only local video and file attachment probing within source boundary
`core-db` MUST 提供 `AccountDb::probe_local_video_candidates` 与 `AccountDb::probe_local_file_attachment`：优先通过 `hardlink.db` 检索，缺失时仅在 `msg/video`、`msg/file`、`FileStorage/Video` 与 `FileStorage/File` 的时间戳优先月份子目录或根目录受限深度只读探测；所有候选路径均 MUST 经 `verify_existing_file_within_root` 拦截符号链接、重解析点与 `..` 路径穿越，并全程保持源目录只读。

#### Scenario: Probe local video and attachment via hardlink or monthly directory fallback
- **WHEN** 仅存在 `hardlink.db` 映射记录，或缺失 `hardlink.db` 但文件位于 `msg/video/<YYYY-MM>/` 或 `msg/file/<YYYY-MM>/`
- **THEN** 探测接口返回位于当前账号源目录边界内的 `(video_path, thumb_path)` 或 `file_path` 供受控预览与导出复用，且源目录未发生任何写入

#### Scenario: Reject traversal filenames and symlinks escaping source root
- **WHEN** 传入包含 `../`、路径分隔符的 `file_name` 或目标文件为指向源目录外部的符号链接
- **THEN** 探测接口安全忽略或返回 `None`，绝不返回源目录边界之外的文件路径
