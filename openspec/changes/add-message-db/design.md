# 设计：微信 4.x 分片与附属库聚合及消息解码

## 上下文与约束

- 对微信原始 `xwechat_files`（本机目录或用户手动指定的离线备份目录）保持严格只读引用；`core-db` 仅打开工作目录 `accounts/<account_id>/db/` 中经 `core-crypto` 解密校验的明文库，且连接强制启用 `SQLITE_OPEN_READ_ONLY`。
- 纯离线红线：所有联系人头像、自定义表情与媒体附件严格仅从本地数据库与本地缓存路径读取，禁止任何 HTTP 外连或请求微信 CDN。
- 微信 4.x 群聊发送者 ID（`Name2Id` / 内部整数映射）可能存在于当前分片或其它元数据表中，需要统一做分片级解析并缓存在内存映射里。

## 目标与非目标

**目标：**
- 支持 Windows 默认/注册表/配置路径下的多账号 `xwechat_files` 自动探测与手动指定离线备份目录导入，并按账号隔离路径打开明文库。
- 完整读取 `contact.db`、`session.db`、多片 `message_*.db` 以及 `media_*.db`（语音 SILK BLOB）、`head_image.db`（本地头像缓存）与 `hardlink.db`（附件本地磁盘映射）。
- 无损解压 Zstd 消息正文，完成 XML/Protobuf 结构化解析，覆盖基础富媒体、`Emoji`（仅本地缓存）、`MergedForward`（嵌套递归展开）及红包、转账、通话、位置、小程序的只读信息卡片摘要；未知扩展类型保留原始类型码并安全降级。
- 面向浏览提供按 `(timestamp, local_id)` 的时间线分页，面向后续 `add-fts-search` 切片提供稳定的 `(shard, local_id)` 顺序遍历与增量游标契约。

**非目标：**
- 不在本切片构建 FTS5 全文索引或写入 `accounts/<account_id>/fts.db`（留待 `add-fts-search` 切片使用轻量 CJK 单字/英数预分词实施）。
- 不在本切片执行 SILK 转 WAV、V1/V2 图片解密或 WxAM 解帧（由 `core-media` 消费本切片提供的字节流与路径完成）。

## 关键技术决策

1. **多账号与离线源目录探测**：探测 Windows 注册表、微信配置与默认路径下的多账号 `xwechat_files`，同时支持显式传入离线 `xwechat_files` 目录路径，统一归一化为只读账号源描述；明文 SQLite 一律从对应的 `accounts/<account_id>/db/` 打开。
2. **分片路由与双游标契约**：扫描 `accounts/<account_id>/db/` 下全部 `message_*.db`，会话浏览按会话定位分片并以 `(timestamp, local_id)` 稳定排序分页输出；另外暴露独立的 `(shard, local_id)` 单调顺序遍历游标接口，供增量全文索引切片按批拉取新增记录并持久化断点。
3. **发送者解析与附属库联合读取**：
   - 会话查询前加载 `contact.db` 与各消息分片的 `Name2Id` 映射表，在查询单会话消息时 $O(1)$ 补齐 `sender_id`、`sender_name` 与 `is_self`。
   - `media_*.db` 按媒体键读取内嵌语音 SILK BLOB 字节切片，直接向 `core-media` 提供内存转码输入；`head_image.db` 提取联系人本地头像缓存数据；`hardlink.db` 结合源 `xwechat_files` 根路径只读解析图片、视频与文件附件的本地磁盘相对/绝对路径（本地缺失时标注缺失状态而不联网拉取）。
4. **扩展消息解析与递归保护**：遇到 Zstd 压缩标记非零则先解压再按类型分发至 XML/Protobuf 解析器；`MergedForward` 采用受最大嵌套深度限制的递归展开（防止畸形载荷引发栈溢出），`Emoji` 仅引用本地缓存索引，红包/转账/通话/位置/小程序提取为统一只读卡片摘要；未知扩展类型或残缺载荷保留原始类型码并退化为可读摘要文本，不阻断整页读取。

## 风险与兜底

- **微信 4.x 小版本表结构微调与附属库缺失**：通过启动时探测 `sqlite_master` 与表列信息兼容可选字段差异或部分附属库未生成场景；在无微信的 CI 环境里用纯代码现场构造覆盖全部附属库与扩展消息类型的合成测试数据库验证查询逻辑。
