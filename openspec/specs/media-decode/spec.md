# media-decode Specification

## Purpose

定义微信 4.x 本地加密图片（旧版 XOR 与动态 V2 容器）、WxAM（`wxgf`）原图以及 SILK v3 语音（含 `media_*.db` 内存 BLOB 与本地文件）的离线解码、账号缓存隔离与诚实降级规则，保障在纯本地环境下尽可能还原真实媒体且绝不联网或伪造内容。

## Requirements

### Requirement: 动态 V2 图片密钥双来源与样本先验校验
针对微信 4.x 启用动态密钥的 V2 图片容器，解码器必须（MUST）支持两种离线密钥来源：从本机 `kvcomm` `key_*.statistic` 提取账号 `code` 并结合 `wxid` 派生（`xor_key = code & 0xFF`、`aes_key = md5(f"{code}{wxid}")[:16]`），以及在缺少本机 `kvcomm` 的离线 `xwechat_files` 手动导入场景下接受 `KeySet` 中可选保存或手动填入的离线 V2 图片密钥作为兜底；两种来源均必须（MUST）通过该账号真实 V2 `.dat` 样本解密命中 JPEG/PNG/GIF/WxAM 魔数头后才启用批量解密，且真实 `code`、密钥与样本严禁写入源码或 Git。

#### Scenario: 通过 kvcomm 派生或离线 KeySet 兜底解密混合 V1/V2 图片
- **WHEN** 传入包含旧版异或图片与动态 V2 容器图片的账号目录及 `wxid`，并提供本机 `kvcomm` 统计文件或 `KeySet` 中的离线 V2 图片密钥
- **THEN** 解码器自动区分容器头格式，经样本魔数头校验通过后还原出完整可读取的 JPEG/PNG/GIF/WxAM 数据

#### Scenario: V2 样本魔数头校验失败时拒绝批量解密
- **WHEN** 派生或手动填入的 V2 图片密钥无法将账号真实 V2 `.dat` 样本解密为 JPEG/PNG/GIF/WxAM 有效魔数头
- **THEN** 解码器中止批量解密并返回明确的样本校验失败错误，不产出损坏的解码文件

### Requirement: WxAM 原图拆包与诚实降级
当原图采用微信私有 WxAM（`wxgf`）封装时，解码器必须（MUST）校验边界并剥离私有容器头后调用外部通过 CLI 或参数配置的本机 `ffmpeg` 解帧；在未配置或缺少 `ffmpeg`、容器头结构异常、或本地原图已被微信清理且无缓存时，必须（MUST）严格返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`，绝不联网拉取微信 CDN 或伪造空白占位图。

#### Scenario: 传入本机 ffmpeg 路径成功解帧 WxAM 原图
- **WHEN** 输入有效 `wxgf` 原图文件并传入可用的本机 `ffmpeg` 可执行路径
- **THEN** 解码器剥离私有头并调用 `ffmpeg` 输出标准 JPEG/PNG 图像至该账号媒体缓存目录

#### Scenario: 缺少 ffmpeg、头结构异常或原图已被清理时诚实降级
- **WHEN** 未配置/缺少本机 `ffmpeg`、`wxgf` 容器头结构异常，或本地原图已被微信清理且无缓存
- **THEN** 接口返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }` 并附带明确诊断原因，不发起网络请求且不生成伪造占位图

### Requirement: SILK v3 内存 BLOB 与文件双入口直转 WAV
针对微信 SILK v3 编码的语音数据，解码器必须（MUST）通过 `build.rs` 与 `cc` 静态编入轻量 SILK v3 C 解码器，同时提供内存字节流（`&[u8]`，直接承接 `core-db` 从 `media_*.db` 读出的语音 BLOB）与本地文件路径双入口，在当前进程内输出标准 24kHz/16-bit 单声道 WAV 音频。

#### Scenario: 直接转码来自 media_*.db 的内存 SILK BLOB
- **WHEN** 传入由 `core-db` 从 `media_*.db` 提取的 SILK v3 语音内存字节流 `&[u8]`
- **THEN** 解码器在当前进程内直接输出标准 24kHz/16-bit 单声道 WAV 音频，无需拉起外部转码进程

#### Scenario: 转码本地 SILK v3 语音缓存文件
- **WHEN** 传入包含 SILK v3 头部的本地语音文件路径
- **THEN** 解码器在当前进程内高速输出标准 24kHz/16-bit 单声道 WAV 文件以供浏览器或离线 HTML `<audio>` 播放

### Requirement: 账号隔离的懒解码缓存与内容哈希去重
解码器必须（MUST）将媒体解码产物统一按账号隔离落盘在工作目录 `accounts/<account_id>/media-cache/` 下，支持按需懒解码并在落盘时依据内容哈希去重复用，同时保持微信源目录严格只读。

#### Scenario: 同账号重复媒体按需懒解码并命中缓存去重
- **WHEN** 同一账号下多条消息指向相同内容哈希的加密图片或语音并触发按需解码
- **THEN** 解码结果仅首次写入 `accounts/<account_id>/media-cache/`，后续请求直接复用既有缓存路径且不修改源目录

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

### Requirement: 账号媒体缓存只读分类统计
`AccountMediaCache` 必须（MUST）提供只读统计方法 `inspect_stats`，按图片、语音、临时残余文件与其它文件分类统计 `<workspace_dir>/accounts/<account_id>/media-cache/` 下的文件数与总字节数并返回 `MediaCacheStats`；当目标 `media-cache/` 目录尚不存在时，必须（MUST）安全返回 `exists: false` 与全 0 统计且严禁强行创建目录；同时提供 `chatfolio-cli decode-media --cache-stats` 与桌面端 `get_media_cache_stats` 查询入口。

#### Scenario: 对不存在或包含多类缓存文件的目录执行只读统计
- **WHEN** 对尚未生成 `media-cache/` 目录的新账号，或包含已解码图片、WAV 语音与 `.tmp` 文件的账号调用 `AccountMediaCache::inspect_stats`（或 `chatfolio-cli decode-media --cache-stats`）
- **THEN** 目录不存在时返回 `exists: false` 且全部计数和字节数为 0 且不创建目录；存在缓存文件时精确返回分类文件数与占用字节数

### Requirement: 账号媒体缓存安全清理、符号链接隔离与写守卫防竞争
`AccountMediaCache` 必须（MUST）提供 `clean_cache`（支持 `scope: All | ImagesOnly | AudioOnly | TempFilesOnly`、`older_than_days`、`dry_run`，返回 `MediaCacheCleanReport`）；清理与统计必须（MUST）仅遍历 `cache_dir` 顶层条目，逐项 `fs::symlink_metadata` 跳过符号链接与子目录（计入 `skipped_files`）并二次规范化校验位于 `cache_dir` 内，绝不触碰 `xwechat_files`、`db/`、`vault.dpapi` 与 `fts.db`。桌面端执行 `clean_media_cache` 前必须（MUST）获取 `ViewerState::acquire_write_guard` 防竞争；CLI 需提供 `chatfolio-cli decode-media --cache-clean <all|images|audio|temp> [--dry-run]`。

#### Scenario: 按范围与天数预演/执行清理并拦截符号链接、子目录及并发读取竞争
- **WHEN** 在包含目标缓存文件、符号链接、子目录及相邻 `db/`/`fts.db` 的工作区目录中调用 `clean_cache`（分别覆盖 `dry_run = true` 与实际按类型/天数清理）或在桌面端调用 `clean_media_cache`
- **THEN** `dry_run` 仅返回 `matched_files` 与 `matched_bytes` 而不删除文件；真实清理仅删除 `cache_dir` 顶层符合条件且经二次规范化校验位于 `cache_dir` 内部的常规文件，符号链接与子目录被安全跳过并计入 `skipped_files`，外部文件及 `db/`/`vault.dpapi`/`fts.db`/`xwechat_files` 均完好无损，且桌面端清理前已通过 `ViewerState::acquire_write_guard` 排空在途懒解码与读取请求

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

### Requirement: 不可变 LGPL FFmpeg 清单与安全获取
仓库必须（MUST）通过 `scripts/ci/ffmpeg-manifest.json` 固定不可变长期保留发布标签（禁止滚动 `latest`）、`HTTPS` 链接、LGPL 许可与 64 位十六进制 `archive_sha256`，并由纯标准库脚本 `scripts/ci/fetch_ffmpeg.py` 执行流式下载或 `--local-archive` 哈希校验、zip-slip 与符号链接成员拦截、可选 `binary_sha256` 校验及原子替换，失败立即清理临时文件，严禁二进制入库。

#### Scenario: 离线校验合法清单并拦截滚动 latest 标签或篡改哈希
- **WHEN** 在 CI 或本地运行 `python3 scripts/ci/fetch_ffmpeg.py --verify-manifest`，或向脚本提供包含 `latest` 标签、非 `HTTPS` 链接、含 GPL/shared 标识资产名或被篡改的压缩包 `SHA-256`
- **THEN** 合法不可变 LGPL 清单离线校验返回退出码 0；非法清单或与清单 `archive_sha256` 不匹配的压缩包被立即拒绝并返回非零退出码，不留下任何临时或目标文件

#### Scenario: 提取合成压缩包时拦截 zip-slip 路径穿越与符号链接成员
- **WHEN** 向 `fetch_ffmpeg.py --local-archive <zip>` 传入包含 `../` 路径穿越、绝对路径、盘符路径或 POSIX 符号链接成员的恶意 ZIP
- **THEN** 脚本在提取阶段立即中止、清理全部临时文件并返回非零退出码，目标路径不产生写入

### Requirement: FFmpeg LGPL 合规与编解码能力构建期实测
当启用 `--verify-lgpl` 时，`scripts/ci/fetch_ffmpeg.py` 必须（MUST）在原子替换目标路径前执行输出二进制的 `-buildconf`、`-decoders` 与 `-encoders`，拒绝 `--enable-gpl` 或 `--enable-nonfree` 构建并确认具备 `hevc` 解码器及 `mjpeg`/`png` 编码器；校验通过后必须（MUST）在输出同目录原子生成 `THIRD_PARTY_FFMPEG_LGPL.txt` 合规声明。

#### Scenario: 拦截 GPL/nonfree 构建并放行合规 LGPL 构建
- **WHEN** 向 `fetch_ffmpeg.py --local-archive <zip> --verify-lgpl` 分别传入合规 LGPL mock 构建、含 `--enable-gpl`/`--enable-nonfree` 的构建及缺失 `hevc`/`mjpeg`/`png` 的构建
- **THEN** 合规 LGPL 构建原子落盘并生成 `THIRD_PARTY_FFMPEG_LGPL.txt`；违规或缺失编解码器的构建在原子替换前被拦截并清理临时文件，不覆盖既有可用目标文件

### Requirement: Tauri 叠加配置隔离 FFmpeg Sidecar 打包边界
项目必须（MUST）将 `bundle.externalBin`（`["binaries/ffmpeg"]`）隔离声明于独立叠加配置 `src-tauri/tauri.ffmpeg.conf.json`，基础 `src-tauri/tauri.conf.json` 必须（MUST）保持不含 `externalBin`，以确保未预置 `ffmpeg` 二进制的本地开发与常规 CI `cargo clippy` / `cargo test` 正常通过；CI 路径过滤规则必须（MUST）覆盖 `src-tauri/tauri.*.conf.json`。

#### Scenario: 保持基础配置无阻塞构建并在叠加配置中声明 sidecar
- **WHEN** 在未下载 `src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 的工作树中执行 `cargo clippy` 与 `cargo test`，或检查 `src-tauri/tauri.ffmpeg.conf.json` 与 `.github/workflows/ci.yml`
- **THEN** 基础 `tauri.conf.json` 不要求本地存在 `ffmpeg` 二进制且检查顺利通过，`tauri.ffmpeg.conf.json` 仅包含 `bundle.externalBin = ["binaries/ffmpeg"]`，CI 在 `openspec-and-policy` 自动执行清单离线校验并在叠加配置变更时触发 Rust 侧检查

### Requirement: 运行期 FFmpeg 解析优先级与 Sidecar 安全防线
桌面宿主必须（MUST）提供 `resolve_effective_ffmpeg` 与显式注入测试入口 `resolve_effective_ffmpeg_with_sources`，按 `Custom > Sidecar > SystemPath > None` 顺序解析：合法自定义 `ffmpeg_path` 优先，其次可执行目录候选 sidecar，其次系统 `PATH` 绝对目录中非符号链接常规 `ffmpeg.exe`/`ffmpeg`，均拒绝符号链接与微信 `xwechat_files`/`db_storage` 源目录（含 NTFS Junction）；既有 `resolve_effective_ffmpeg_with_exe_dir` 必须（MUST）隔离真实宿主 `PATH`。

#### Scenario: 按 Custom 优先、失效回退 Sidecar 与全无诚实降级顺序解析
- **WHEN** 分别在配置合法自定义路径、自定义路径缺失但同目录存在合法 sidecar（按 `ffmpeg.exe`、`ffmpeg-x86_64-pc-windows-msvc.exe`、`binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 顺序）、以及两者均缺失的环境中调用 `resolve_effective_ffmpeg_with_exe_dir`
- **THEN** 依次返回 `FfmpegSource::Custom`、`FfmpegSource::Sidecar` 与 `FfmpegSource::None`，聊天浏览器与离线导出均按解析结果驱动 WxAM 解帧或诚实降级缩略图

#### Scenario: 拒绝符号链接与落入微信源目录的伪造 Sidecar
- **WHEN** 可执行文件同目录中的 `ffmpeg.exe` 候选为符号链接，或可执行目录位于微信 `xwechat_files` / `db_storage` 源目录内部
- **THEN** 解析器安全拒绝该候选路径且不返回 `FfmpegSource::Sidecar`，确保微信源目录只读与运行期可执行文件安全边界

#### Scenario: 探测系统 PATH 中合法 ffmpeg 并拦截相对路径、符号链接与微信目录
- **WHEN** 在无自定义路径与 sidecar 且注入含相对路径干扰项、微信源目录/NTFS Junction 伪造项及合法绝对目录 `ffmpeg.exe` 的 `path_env` 时调用 `resolve_effective_ffmpeg_with_sources`
- **THEN** 解析器安全跳过相对路径与不合规候选，命中合法绝对目录中的常规 `ffmpeg.exe` 返回 `FfmpegSource::SystemPath`（全非法时返回 `FfmpegSource::None`）

### Requirement: 桌面端与前端向后兼容呈现 FFmpeg 生效来源
桌面宿主 `AppShellStatus` 与 `ViewerAccountContextDto` 必须（MUST）支持暴露 `ffmpeg_source`（`custom` / `sidecar` / `system_path` / `none`）及可用状态字段；前端设置页、消息流面板与消息详情弹窗必须（MUST）按 `ffmpeg_source`（将 `system_path` 视为可用且缺省时按 `has_ffmpeg_configured` 向后兼容回退）准确展示状态。

#### Scenario: 设置页与聊天浏览页按来源状态展示且向后兼容旧版响应
- **WHEN** 前端收到包含 `ffmpeg_source` 为 `"sidecar"`、`"custom"` 或 `"none"` 的壳层与账号上下文状态，或收到省略 `ffmpeg_source` 字段的向后兼容状态
- **THEN** 设置页与聊天视图准确展示对应状态徽标与说明文案（留空自动启用内置 LGPL sidecar），省略字段时平滑回退至 `has_ffmpeg_configured` 语义且不崩溃

#### Scenario: 设置页与聊天浏览页正确呈现 system_path 状态且不误报降级
- **WHEN** 前端收到包含 `ffmpeg_source: "system_path"` 的壳层与账号上下文状态
- **THEN** 设置页展示「系统 PATH 可用」状态徽标，聊天消息流不显示「部分动图仅显示缩略图」降级徽标

### Requirement: Offline emoticon key fallback verification
当缺失本地 `kvcomm` 目录或 `kvcomm` 未命中候选密钥时，`core-media` SHALL 支持从 `KeySet.emoticon_key` 回退获取 16 字节 AES-128 密钥，并 MUST 使用目标表情加密样本的前缀魔数头校验通过后方可用于批量解密。

#### Scenario: Verify offline emoticon key against sample cipher
- **WHEN** `kvcomm` 未提供且入参 `KeySet` 含有 `emoticon_key`
- **THEN** 若样本解密后满足已知图片/动画文件头校验，返回 `EmoticonKeySource::OfflineKeySet`；若头校验失败，MUST 返回明确错误而不输出错误解码图像

### Requirement: Animated WxAM (wxgf) decoding to GIF or WebP
`WxamDecodeOptions` SHALL 支持识别多帧 HEVC Annex-B `wxgf` 码流并在表情包或动态图场景下解码为 `GIF` 或 `WebP`（含 `WebP -> GIF` 自动回退），单帧输入则保持静态图片输出且不截断多帧表情动画。

#### Scenario: Multi-frame WxAM stream decodes to animated GIF
- **WHEN** 输入包含多个有效 HEVC 帧边界的 `wxgf` 载荷且 `animated_output_format` 为 `Gif`（或 `Webp` 回退至 `Gif`）
- **THEN** `core-media` 不再传入 `-frames:v 1`，调用内置 `ffmpeg` 输出动画文件并按目标后缀写入 `media-cache/`

#### Scenario: Single-frame WxAM preserves static output format
- **WHEN** 输入仅包含单帧的 `wxgf` 载荷
- **THEN** 即使设置了 `animated_output_format`，解码器仍按静态格式（`Jpeg` 或 `Png`）输出

#### Scenario: Safe export of cached media outside protected workspace paths
- **WHEN** 用户触发桌面端大图另存为缓存媒体文件
- **THEN** 后端 MUST 校验源路径位于账号 `media-cache/` 且目标路径不在 `xwechat_files`、工作目录根、`db/`、`fts.db` 或 `vault.dpapi` 等受保护位置后再执行原子拷贝

### Requirement: Voice player seeking, playback speed, and continuous auto-play
桌面聊天浏览器单实例 `<audio>` 语音播放器 MUST 支持激活态进度拖动定位、在 `1x`、`1.25x`、`1.5x`、`2x` 之间切换并跨曲目保持倍速、可选在单条播完后自动连播当前会话时间序下一条语音，以及在切换会话、切换账号或解码失败时立即中止播放并回收关联 `Blob URL`。

#### Scenario: Seek, preserve playback rate across auto-play, and stop cleanly on session switch
- **WHEN** 用户拖动已加载语音的进度条、切换播放倍速为 `1.5x` 并开启自动连播，随后在当前语音播完前自然结束或中途切换会话
- **THEN** 拖动精准定位音频播放偏移，自然播完后自动顺序加载下一条语音并保持 `1.5x` 倍速，而切换会话或账号时立即中止播放并释放不再使用的 `Blob URL`

### Requirement: Safe single-voice WAV export via cached media boundary
用户触发单条语音“另存 WAV”时，系统 SHALL 优先复用或按需将 `SILK v3` 解码为账号隔离 `media-cache/` 中的 24kHz 单声道 `WAV`，再通过受控 `save_cached_media_as` 边界写至用户选定且不在工作目录与 `xwechat_files` 受保护位置之外的 `.wav` 文件。

#### Scenario: Export decoded voice WAV outside protected paths and reject protected destinations
- **WHEN** 用户点击语音气泡或控制条中的“另存 WAV”，并将目标路径分别指向安全外部目录与受保护的 `workspace`/`db/`/`xwechat_files`/`..` 路径
- **THEN** 外部安全路径原子写入合法 `RIFF`/`WAVE` 文件且不修改源库，受保护路径被后端拦截并阻止写入

### Requirement: Controlled token-bound local video streaming without broad asset protocol
桌面宿主 MUST 在不启用 Tauri 宽泛 `assetProtocol` 与外部 HTTP 权限的前提下，通过 `resolve_viewer_video` 签发绑定账号与源文件的临时不透明令牌，并注册 `chatfolio-media` 自定义协议处理 `GET`/`HEAD` 与 HTTP `Range` 分块流式读取（返回 `206 Partial Content` / `416`）；当账号进入写守卫或切换账号/刷新会话时，MUST 立即失效相关视频流令牌（返回 `404` / `503`），原视频缺失时诚实降级本地缩略图或明确原因。

#### Scenario: Stream local video with HTTP Range support and invalidate tokens on write guard
- **WHEN** 通过 `resolve_viewer_video_with_paths` 获取令牌并请求合法 `Range: bytes=0-15` 与非法越界 Range，随后对该账号获取 `acquire_write_guard` 并再次请求原令牌
- **THEN** 合法范围请求返回 `206 Partial Content` 与准确字节片，越界范围返回 `416`，写守卫或切账号使令牌立即失效返回 `404` 而不抢占文件锁

### Requirement: Safe local file attachment reveal, guarded open, and copy export
桌面宿主 MUST 仅接受业务标识（`md5`、`file_name`、`timestamp`、`category`）并由后端重新解析验证本地附件路径，严禁接受前端磁盘绝对路径；提供文件夹定位（`reveal_viewer_attachment`，在 Windows 下仅选中条目）、受控打开（`open_viewer_attachment`，MUST 拦截 `.exe`/`.bat`/`.ps1`/`.cmd`/`.vbs`/`.js`/`.msi`/`.lnk` 等可执行及脚本扩展名）与受控目录另存副本（`save_viewer_attachment_as`，拦截 `workspace`/`db/`/`vault.dpapi`/`xwechat_files`/`..`）。

#### Scenario: Block direct execution of dangerous extensions while allowing safe reveal and external copy
- **WHEN** 分别针对 `.bat`/`.exe` 危险附件调用 `open_viewer_attachment`，以及针对 `.pdf` 安全附件调用 `save_viewer_attachment_to_path_with_paths`（覆盖合法外部路径与受保护工作区/源目录路径）
- **THEN** 危险扩展名直接打开请求被拦截并返回明确安全提示，安全附件可成功复制至受控外部目录而受保护目录与 `..` 路径被拒绝
