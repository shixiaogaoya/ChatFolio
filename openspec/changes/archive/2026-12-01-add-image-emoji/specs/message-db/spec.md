## Purpose

规范 `message-db` 对只读 `emoticon.db` 表情元数据关联以及合并转发子媒体安全元数据提取的要求。

## ADDED Requirements

### Requirement: Read-only emoticon.db discovery and safe metadata lookup
`core-db` SHALL 在不改变既有 `missing_auxiliary` 语义的前提下于 `AccountDbInventory` 独立发现 `emoticon.db`，并提供只读接口按 MD5 检索或列举表情标题、尺寸、扩展名与分组标识，且 MUST NOT 读取或透传任何外链 CDN URL 或内嵌解密密钥。

#### Scenario: Lookup emoticon metadata without leaking URLs or keys
- **WHEN** 工作区只读 `db/` 目录包含有效 `emoticon.db` 且表内同时存有 `md5`、`caption`、`width`、`height`、`product_id` 与敏感列（如 `cdn_url`、`aes_key`）
- **THEN** `lookup_emoticon_by_md5` 与 `list_emoticon_records` MUST 仅返回脱敏后的展示元数据，且不会向源库写入任何数据

### Requirement: Sanitized sub-media metadata in merged-forward items
`core-db` 解析合并转发 `recordinfo` XML 时 SHALL 为图片与表情类 `ForwardedItem` 提取清洗后的子媒体定位字段（`media_md5`、`thumb_md5`、`data_id`、`file_size`、`media_ext`），同时过滤掉任何 `http(s)://` 外链或密钥属性。

#### Scenario: Extract safe forwarded sub-media fields from recordinfo XML
- **WHEN** 合并转发消息包含嵌套图片或表情 `dataitem` 节点
- **THEN** 对应的 `ForwardedItem` MUST 保留规范化十六进制 `media_md5`/`thumb_md5` 与安全 `data_id`/`file_size`/`media_ext`，以便桌面端直接定位并预览本地或已解码媒体
