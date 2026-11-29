# 设计：微信 4.x 本地自定义表情探测、离线解密与降级展示

## 上下文与约束

- 承接 `add-media-decode`、`add-message-db` 与 `add-chat-viewer` 建立的纯离线媒体解码、只读浏览与受控二进制 IPC 架构（业务动机与不做边界见 `proposal.md`）。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` 强约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 严禁引入任何网络依赖；前端 CSP 与后端解析严禁提取或请求微信表情 CDN URL。
  2. 微信 `xwechat_files` / `source_account_dir` 全程严格只读，所有表情解码产物仅写入 `accounts/<account_id>/media-cache/`。
  3. 不涉及进程扫描与 `0x0410` 权限变更，不触碰 `vault.dpapi` 数据库主密钥字段。
  4. 测试一律使用代码现场合成的加密样本与 `wxid_synthetic_*` 标识，严禁真实 `wxid`、密钥、`kvcomm` 或真实表情文件入库。
  5. 当 `Persist` 为 `WxAM`（`wxgf`）且未配置 `ffmpeg_path` 时，严格走诚实降级与本地 `Thumb` 缩略图解码，不自动下载 `ffmpeg`。

## 模块边界与数据流

### 1. `crates/core-media`（表情离线密钥派生、CBC 解密与分层缓存解码）

- **密钥材料与防绕过校验（`EmoticonKeySpec`）**：
  - 参照既有 `V2ImageKeySpec` 设计：`EmoticonKeySpec` 实现 `Clone + PartialEq + Eq + Zeroize + ZeroizeOnDrop`（自定义 `fmt::Debug` 脱敏 `[REDACTED]`），内部私有保存 `aes_key: [u8; 16]`、`fingerprint_prefix: [u8; 4]` 与 `verified_key_digest: Option<[u8; 32]>`；仅当通过样本魔数头校验时写入当前密钥对应的 `SHA-256` 绑定摘要，`is_sample_verified()` 核验摘要一致方允许执行 `decrypt_emoticon_bytes`。
  - `EmoticonKeySpec::derive_candidates_from_code(code: u64, wxid: &str) -> [Self; 2]`：使用 `Zeroizing::new(format!("{code}{wxid}EMOTICON"))` 计算 `MD5` 摘要，派生两类候选（16 字节原始 MD5 摘要与小写 32 位十六进制字符串前 16 个 ASCII 字节），派生后立即擦除临时缓冲。
- **`AES-128-CBC` 解密与样本验真（`decrypt_emoticon_bytes` / `resolve_and_verify_emoticon_key`）**：
  - 在 `crates/core-media/Cargo.toml` 启用 workspace 已有的 `cbc` crate（`cbc = "0.1"`）；`decrypt_emoticon_bytes(data: &[u8], key: &EmoticonKeySpec) -> Result<Vec<u8>, MediaError>` 校验 `key.is_sample_verified()`、输入非空且按 16 字节块对齐后，以 `aes_key` 同时作为 `key` 与 `IV` 执行 `AES-128-CBC` + `PKCS7` 去填充解密。
  - `resolve_and_verify_emoticon_key(kvcomm_dir: Option<&Path>, wxid: Option<&str>, sample_bytes: &[u8]) -> Result<EmoticonKeySpec, MediaError>` 复用 `extract_kvcomm_codes` 遍历同账号 `kvcomm` 目录中的 `code`，逐个试解 `sample_bytes`，仅当明文头部命中 `detect_plaintext_image_format`（`PNG`、`GIF`、`JPEG`、`WEBP`、`BMP`、`WxAM`）时标记为已校验并返回；失败返回明确脱敏错误，不泄露密钥或 `code`。
- **分层表情缓存解码入口（`AccountMediaCache::decode_emoji_bytes_cached`）**：
  - 签名与参数边界：`pub fn decode_emoji_bytes_cached(&self, raw: &[u8], v2_key: Option<&V2ImageKeySpec>, emoticon_key: Option<&EmoticonKeySpec>, wxam_options: &WxamDecodeOptions) -> Result<DecodeOutcome, MediaError>`。
  - 按确定性分层顺序处理（全程以 `raw_hash = Self::sha256_hex(raw)` 作为内容去重键）：
    1. **缓存命中复用**：检查 `media-cache/` 是否已存在 `<raw_hash>.<jpg|png|gif|webp|bmp>` 或 WxAM 目标输出扩展名（若输入为 `wxgf` 或加密后可解出 `wxgf`），命中则直接返回 `DecodeOutcome::Decoded`；
    2. **明文魔数直存**：`detect_plaintext_image_format(raw)` 命中且非 `WxAM` 时，直接原子写入 `<raw_hash>.<ext>` 并返回；
    3. **裸 `WxAM`（`wxgf`）**：命中 `WXAM_HEADER_PREFIX` 时转交 `decode_wxam_bytes_to_file`（有可用 `ffmpeg_path` 时解帧落盘，否则诚实返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`）；
    4. **动态 `V2` 容器**：命中 `V2_HEADER_PREFIX` 时走 `decrypt_v2_bytes`；若明文为 `wxgf` 再交 `decode_wxam_bytes_to_file`，否则按明文格式原子落盘；
    5. **微信 4.x `AES-128-CBC` 表情**：若传入已验真 `emoticon_key` 且 `decrypt_emoticon_bytes` 成功并命中 `detect_plaintext_image_format`，若为 `wxgf` 则转交 `decode_wxam_bytes_to_file`，否则按明文格式原子落盘；
    6. **`V1` XOR 兜底**：尝试 `decrypt_v1_xor_bytes`，成功且解出 `wxgf` 时转交 `decode_wxam_bytes_to_file`，否则原子落盘；全部路径均未匹配时返回明确脱敏 `MediaError`（绝不产出损坏文件）。

### 2. `crates/core-db`（表情 XML 与 `packed_hints` MD5 兼容性提取）

- **`PackedInfoHints` 多候选留存（`crates/core-db/src/parser.rs`）**：
  - 保留既有 `pub md5: Option<String>` 向下兼容，同时新增 `pub md5_candidates: Vec<String>`（去重保持出现顺序，所有候选均严格校验为 32 位 ASCII 十六进制并规范化为小写）。
- **`parse_emoji_xml` 兼容与兜底**：
  - 将 `packed_hints: Option<&PackedInfoHints>` 传入 `parse_emoji_xml`；在 `<emoji>` 节点按顺序探测 `md5`、`MD5`、`androidmd5` 属性（过滤空串、trim 后仅采纳合法 32 位十六进制并转为小写），均缺失或非法时回落到 `packed_hints.and_then(|h| h.md5_candidates.first().cloned())`。
  - 本地缓存索引键仅基于 `product_id` 与规范化 `md5` 构造（`emoji/<product_id>/<md5>` 或 `emoji/custom/<md5>`），严禁读取或保留 `cdnurl`/`thumburl`/`externurl` 等任何远端 URL 属性。

### 3. `src-tauri/src/viewer.rs`（4.x 分层目录探测、会话缓存与 `Thumb` 降级）

- **分层表情目录探测（返回 `(original_path, thumb_path)`）**：
  - 校验并规范化 `md5` 为 32 位小写十六进制后，提取两字符分桶目录 `bucket = &md5[..2]`：
    - **原图候选（`original_path`）**：按优先级探测 `business/emoticon/Persist/<bucket>/<md5>`、`emoticon/Persist/<bucket>/<md5>`、`business/emoticon/Persist/<md5>`、`emoticon/Persist/<md5>`、`cache/<YYYY-MM>/Emoticon/<bucket>/<md5>`（仅遍历顶层 `cache/` 下合法 `YYYY-MM` 年月子目录，不递归任意深层目录）、`cache/Emoticon/<bucket>/<md5>`、`cache/Emoticon/<md5>`，以及旧版 3.x 扁平目录（`FileStorage/CustomEmotion`、`msg/emoji`、`FileStorage/Cache`，支持无后缀及 `.gif`/`.png`/`.jpg`/`.webp`/`.dat`）；
    - **缩略图候选（`thumb_path`）**：按优先级探测 `business/emoticon/Thumb/<bucket>/<md5>`、`emoticon/Thumb/<bucket>/<md5>`、`business/emoticon/Thumb/<md5>`、`emoticon/Thumb/<md5>`、`cache/<YYYY-MM>/Emoticon/<bucket>/<md5>_t`、`cache/Emoticon/<bucket>/<md5>_t` 及旧版 `*_t.dat`；
    - **路径安全边界**：每次命中前均经过 `verify_existing_file_within_root(&canonical_root, &candidate)`，拒绝符号链接、目录重解析点、`..` 穿越与任何落于 `canonical_root` 之外的文件。
- **会话级密钥缓存与 `Thumb` 自动降级**：
  - 在 `ViewerSession` / `SessionHandle` 新增 `verified_emoticon_key: Option<EmoticonKeySpec>`（切账号或配置变化时随会话销毁自动 `ZeroizeOnDrop`）。
  - 在 `locate_image_candidates` 中当 `kind == ViewerImageKind::Emoji` 且尚未确定本地路径时，合并 4.x 探测出的 `(original_path, thumb_path)`，再进入既有的 `Thumb` / `Original` 分支策略。
  - 解码入口对 `kind == ViewerImageKind::Emoji` 调用 `AccountMediaCache::decode_emoji_bytes_cached`：若字节既非缓存命中、也非明文/V2/WxAM 且会话尚未缓存 `verified_emoticon_key`，先尝试通过 `resolve_or_verify_session_emoticon_key` 结合 `kvcomm_dir` + `wxid` 验真并缓存密钥后再解码。
  - 当 `Persist` 原图为 `wxgf` 且未配置可用 `ffmpeg_path`（或头异常）触发 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }` 时，经 `decode_fallback_thumbnail_file`（`thumbnail_path: None` 防递归）继续通过 `decode_emoji_bytes_cached` 解码 `Thumb`（包括 AES-128-CBC 加密的 `Thumb`），将可渲染缩略图连同真实 `fallback_reason` 与 `status = "fallback_thumbnail"` 返回前端；若 `Thumb` 不存在或同样无法解码，则返回 `cache_key: None` 与真实 `fallback_reason`。

### 4. `src/components/viewer/`（表情解码图优先与真实降级原因显示）

- **`MessageBubble.tsx` & `MessageCardView.tsx`**：
  - `LazyImageOrEmojiBody` 在 `kind === "emoji"` 时检查 `hasDecodedImage = Boolean(imageUrl) && !imageLoadFailed`：
    - 只要 `hasDecodedImage` 为真（不论 `resolved?.status === "decoded"` 还是 `resolved?.status === "fallback_thumbnail"`），优先渲染 `<img src={imageUrl} />`；当 `resolved?.status === "fallback_thumbnail"` 时展示紧凑“缩略图降级”提示并在悬浮/下方呈现 `resolved.fallback_reason`；
    - 仅当 `loading` 结束后仍无可用图像（`!md5`、`resolved?.status === "not_found"`、后端报错 `errorMsg`、`imageLoadFailed` 或 `!imageUrl`）时渲染占位卡片，并将 `fallbackReason = errorMsg || resolved?.fallback_reason || ...` 透传给 `MessageCardView` / 占位卡片展示真实离线降级原因。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| `AES-128-CBC` 依赖来源 | **在 `crates/core-media/Cargo.toml` 复用 workspace 既有 `cbc` crate** | **手写 CBC 异或链**：增加边界与 padding oracle/越界风险，且 `Cargo.lock` 与根 `Cargo.toml` 已锁定并优化 `cbc` 编译档位 |
| 表情密钥缓存与隔离 | **独立 `EmoticonKeySpec`（`Zeroize + ZeroizeOnDrop` + 样本绑定摘要）** | **复用 `V2ImageKeySpec` 字段存放表情密钥**：两者派生公式（是否带 `"EMOTICON"` 后缀）、解密模式（ECB vs CBC）与样本魔数集合不同，混用易引发跨容器误校验 |
| `cache/<YYYY-MM>/Emoticon` 探测 | **只读列举 `cache/` 顶层 `YYYY-MM` 目录后直接拼接 `<bucket>/<md5>`** | **全目录树递归扫描 `WalkDir`**：在大型微信缓存目录中会产生不可控 I/O 抖动，且更易误触深层无关目录或重解析点 |
| 表情缓存键去重策略 | **继续以原始密文/文件 `SHA-256` 命名落盘 `media-cache/`，与 `AccountMediaCache` 统计/清理完全兼容** | **在 `media-cache/` 新建 `emoji/` 子目录**：现有 `inspect_stats`、`clean_cache` 与 `read_cached_bytes` 严格仅扫描并校验顶层 `<64-hex>.<ext>` 常规文件，建子目录会破坏缓存统计清理与白名单读取 |

## 风险与权衡

- **[风险] 仅通过 `AES-128-CBC` 解密极小字节样本时可能因偶然 PKCS7 字节对齐出现误判** → **缓解**：样本验真与正式解密均强制要求解密明文同时命中 `detect_plaintext_image_format`（`PNG/GIF/JPEG/WEBP/BMP/WxAM`）才认定密钥有效；`decode_emoji_bytes_cached` 在 CBC 路径对未命中明文魔数的结果绝不落盘。
- **[风险] `Persist` 为 `wxgf` 且 `Thumb` 同样加密时，若降级分支仍走 `decode_image_bytes_cached` 会导致 `Thumb` 解密失败** → **缓解**：`decode_fallback_thumbnail_file` 根据请求类型区分走 `decode_emoji_bytes_cached` 或 `decode_image_bytes_cached`（同时保持 `thumbnail_path: None` 防递归），确保加密 `Thumb` 可用 `EmoticonKeySpec` 正常解出。
- **[风险] 本机无真实微信 4.x `business/emoticon` 运行期数据时部分场景无法在 CI 覆盖** → **缓解**：在 `core-media`、`core-db` 与 `src-tauri` 全部编写纯代码合成加密样本（AES-128-CBC、`wxgf` + 加密 `Thumb`、分桶目录与符号链接越界样本）与单元测试覆盖主干逻辑，并在 `tasks.md` 专门保留 `[ ] 5.2` 真机桌面窗口人工验收项。
