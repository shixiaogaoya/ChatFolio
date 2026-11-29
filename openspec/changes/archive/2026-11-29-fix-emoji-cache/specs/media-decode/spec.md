# Spec Delta: 微信 4.x 自定义表情离线解密与分层降级（media-decode）

## ADDED Requirements

### Requirement: 微信 4.x 自定义表情离线密钥派生与 AES-128-CBC 解密
针对微信 4.x 加密自定义表情，解码器必须（MUST）提供受 `Zeroize + ZeroizeOnDrop` 保护的 `EmoticonKeySpec`，支持从同账号 `kvcomm` `code` 与 `wxid` 离线派生 `md5(f"{code}{wxid}EMOTICON")` 的 16B 原摘要与前 16 ASCII 十六进制字符两类候选，且必须（MUST）经样本明文魔数头（`PNG/GIF/JPEG/WEBP/BMP/WxAM`）验真绑定后方可通过 `decrypt_emoticon_bytes` 执行 `AES-128-CBC`（`key = IV`、`PKCS7`）解密。

#### Scenario: 从 kvcomm 派生并验真表情密钥后解密 AES-128-CBC 样本
- **WHEN** 传入同账号 `kvcomm` 目录、`wxid` 及 `AES-128-CBC`（`key = IV`、`PKCS7`）加密的自定义表情样本（分别覆盖 16B 原摘要密钥与前 16 ASCII 十六进制字符密钥）
- **THEN** `resolve_and_verify_emoticon_key` 经明文图像魔数头校验绑定并返回已验真 `EmoticonKeySpec`，`decrypt_emoticon_bytes` 正确还原明文图像字节

#### Scenario: 未验真表情密钥或魔数校验失败时拒绝解密
- **WHEN** 传入未通过样本魔数校验的 `EmoticonKeySpec`，或传入无法解密为 `PNG/GIF/JPEG/WEBP/BMP/WxAM` 合法魔数头的损坏样本
- **THEN** 解密函数返回明确脱敏错误（不泄露 `code` 或密钥明文），且不产生任何缓存写入

### Requirement: 微信 4.x 分层表情缓存解码
`AccountMediaCache` 必须（MUST）提供分层表情缓存解码入口 `decode_emoji_bytes_cached`，按内容 `SHA-256` 复用 `media-cache/` → 明文图像魔数直存 → `wxgf` 交 `WxAM` 拆包解帧/降级 → 动态 `V2` 容器 → `AES-128-CBC` 表情解密 → `V1` XOR 兜底解密顺序处理，并按内容哈希去重原子落盘。

#### Scenario: 按分层优先级解码多种表情容器并命中 media-cache 去重
- **WHEN** 依次向 `decode_emoji_bytes_cached` 传入明文、`wxgf`、动态 `V2`、`AES-128-CBC` 及 `V1` XOR 编码的自定义表情字节并重复请求同一载荷
- **THEN** 解码器按分层顺序还原图像并原子写入 `accounts/<account_id>/media-cache/`，重复请求直接复用既有缓存且保持微信源目录只读

### Requirement: 微信 4.x 表情分层目录探测与 Thumb 缩略图诚实降级
桌面宿主对 `kind = "emoji"` 必须（MUST）探测微信 4.x 分桶布局及兼容 3.x 目录并返回 `(original_path, thumb_path)`，所有路径必须（MUST）经 `verify_existing_file_within_root` 防穿越与重解析点逃逸；当 `Persist` 为 `wxgf` 且缺少可用 `ffmpeg` 时，必须（MUST）诚实降级并自动尝试经 `decode_emoji_bytes_cached` 解码本地 `Thumb` 缩略图，全程绝不请求微信 CDN。

#### Scenario: 探测微信 4.x 分桶表情目录并拦截符号链接与路径穿越
- **WHEN** 账号源目录包含 `business/emoticon/{Persist,Thumb}/<md5[0..2]>/<md5>`、`emoticon/{Persist,Thumb}/...`、`cache/<YYYY-MM>/Emoticon/<md5[0..2]>/<md5>`、`cache/Emoticon/...` 或旧版 3.x 目录，或存在指向符号链接/目录外文件的候选路径
- **THEN** 探测接口返回合法的 `(original_path, thumb_path)` 元组，符号链接与越界路径被 `verify_existing_file_within_root` 安全过滤

#### Scenario: Persist 为 wxgf 且无 ffmpeg 时诚实降级并解码加密 Thumb
- **WHEN** 微信 4.x 自定义表情 `Persist` 原图为 `wxgf`（明文或经 `AES-128-CBC` 解出 `wxgf`）且未配置可用 `ffmpeg_path`，同时存在 `AES-128-CBC` 加密的 `Thumb` 文件
- **THEN** 后端返回 `status = "fallback_thumbnail"` 与明确 `fallback_reason`，并自动经 `decode_emoji_bytes_cached` 解码 `Thumb` 写入 `media-cache/` 返回可用 `cache_key`，全程零联网
