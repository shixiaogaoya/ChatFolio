# Spec Delta: 桌面聊天浏览受控媒体懒加载与安全送达（media-decode）

## ADDED Requirements

### Requirement: 受控二进制 IPC 送达本地头像与解码媒体且不启用宽泛文件协议
桌面宿主必须（MUST）通过受控 IPC 二进制响应（`tauri::ipc::Response`）按业务标识（联系人 `username`、图片/表情 `md5`、语音消息标识或严格校验后的账号缓存键）向前端返回 `head_image.db` 本地头像字节与 `accounts/<account_id>/media-cache/` 中的已解码媒体字节，前端必须（MUST）通过 `invoke<ArrayBuffer>` 结合对应 MIME 类型（本地头像按魔数头嗅探图像格式）构造 `Blob URL` 渲染并在切换会话、切换账号或组件卸载时调用 `URL.revokeObjectURL` 及时回收；桌面窗口 CSP 必须（MUST）补充 `media-src 'self' blob: data:` 且严禁放开 `http:`/`https:` 外部图片或媒体源，本切片不启用 Tauri `assetProtocol`，后端严禁接受前端任意磁盘绝对路径或提供任意文件读取能力。

#### Scenario: 通过受控二进制 IPC 获取本地头像并校验缓存键边界
- **WHEN** 前端按合法联系人标识或缓存键请求本地头像或已解码媒体，或传入含路径分隔符、`..`、非白名单扩展名的非法缓存键
- **THEN** 合法请求以原始二进制流返回并经前端 `ArrayBuffer` 构造 `Blob URL` 渲染且于卸载时释放；非法缓存键被后端立即拦截并返回 `INVALID_ARGUMENT` 脱敏错误

### Requirement: 图片与本地 Emoji 分级懒解码及并发限流
桌面端图片与本地 `Emoji` 必须（MUST）仅在进入可视区或打开大图预览时按需触发 `AccountMediaCache` 懒解码与内容 `SHA-256` 去重落盘，并区分变体参数 `variant: "thumb" | "original"`（消息流默认 `"thumb"` 优先本地缩略图、缺失回退原图；大图预览升级 `"original"` 解码原图）；后端与前端必须（MUST）分别实施有界解码并发限流，且前端切换会话或账号时必须（MUST）丢弃过期请求。

#### Scenario: 消息流默认加载缩略图并在大图预览升级请求原图
- **WHEN** 用户在消息流滚动加载图片并随后点击打开大图预览，或快速切换会话触发批量懒加载
- **THEN** 消息流以 `variant = "thumb"` 优先解码本地缩略图（缺失回退原图），大图预览升级为 `variant = "original"` 解码原图；前后端均受并发上限限流，切换会话后过期请求被丢弃且命中 `media-cache/` 去重

### Requirement: 离线 V2 图片密钥复用与 WxAM 诚实降级展示
面对动态 V2 `.dat` 图片，后端必须（MUST）优先尝试本机 `kvcomm` 派生密钥，在缺失本机 `kvcomm` 或离线导入场景下自动只读解封当前账号 `vault.dpapi` 中保存的 `v2_media_key`（经 `Zeroize + ZeroizeOnDrop` 内存保护与样本魔数头验真后缓存于会话内存）；当 WxAM（`wxgf`）原图缺少可用 `ffmpeg`、容器头异常、本地原图已被清理或 `Emoji` 本地缓存缺失时，必须（MUST）诚实返回 `fallback_thumbnail`（存在本地缩略图时解码送达并附原因）或本地缺失元数据卡片，绝不联网微信 CDN。

#### Scenario: 离线导入账号懒解码 V2 图片并在 WxAM 缺少 ffmpeg 时诚实降级
- **WHEN** 离线导入账号（无本机 `kvcomm`）加载动态 V2 普通图片与 WxAM 原图且未配置本机 `ffmpeg_path`
- **THEN** 后端经 `vault.dpapi` 中的 `v2_media_key` 通过样本魔数头校验后解码 V2 普通图片并写入 `media-cache/`；对 WxAM 原图诚实返回 `fallback_thumbnail` 状态与明确原因（若本地缩略图存在则解码送达缩略图），全程零联网

#### Scenario: 本地 Emoji 缓存缺失时展示元数据卡片而不联网
- **WHEN** 会话中某条 `Emoji` 消息在本地磁盘与缓存目录中均不存在对应资源
- **THEN** 后端返回本地缺失状态，前端渲染只读元数据占位卡片而不发起任何远端表情 CDN 请求

### Requirement: 可选向后兼容本机 ffmpeg_path 配置边界
`GlobalConfig` 必须（MUST）提供可选且默认为空（`None`）的 `ffmpeg_path` 字段并保持对既有 `config.json` 的完全向后兼容，供用户在本地测试场景显式指定本机已安装的 `ffmpeg` 可执行路径以驱动 WxAM 解帧；配置校验必须（MUST）拒绝相对路径、空字节及指向微信源目录的路径，未配置或目标不可用时必须（MUST）无崩溃回落至 `FallbackThumbnail`，严禁将 `ffmpeg` 二进制提交进源码树或在运行期自动下载。

#### Scenario: 兼容读取旧版 config.json 与显式指定本机 ffmpeg_path
- **WHEN** 应用读取不含 `ffmpeg_path` 的既有 `config.json`，或用户显式配置指向本机 `ffmpeg` 可执行文件的绝对路径
- **THEN** 既有配置无损加载为 `ffmpeg_path: None` 且 WxAM 正常降级；配置合法绝对路径时后端将其传入 `WxamDecodeOptions` 执行本机解帧，全程不自动下载且不修改微信源目录

### Requirement: 语音消息按需内存直转 WAV 与单实例互斥播放
用户点击播放语音消息时，桌面宿主必须（MUST）优先按消息标识从 `media_*.db` 提取内嵌 SILK v3 内存 BLOB（缺失时回退已解析的本地语音文件），交由 `AccountMediaCache` 在进程内直转为 24kHz/16-bit 单声道 WAV 并按内容 `SHA-256` 去重缓存，再通过受控二进制 IPC 送达前端；前端必须（MUST）维护单实例 `<audio>` 播放控制，切换播放另一条语音、切换会话/账号或离开聊天视图时立即停止前一条音频并释放关联 `Blob URL`。

#### Scenario: 点击语音消息按需转码播放并在切换时互斥停止
- **WHEN** 用户点击播放一条语音消息后，在播放结束前点击另一条语音消息或切换至其他会话
- **THEN** 后端将 SILK BLOB 进程内直转 WAV 并命中账号缓存去重返回，前端单实例播放器立即中止上一条音频并回收不再使用的 `Blob URL`
