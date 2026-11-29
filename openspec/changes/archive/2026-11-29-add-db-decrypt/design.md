# 设计：SQLCipher 4 并行增量解密引擎

## 上下文与约束

- 微信 `xwechat_files/<wxid>/db_storage/` 下的原始数据库在微信运行期间可能被锁定或持续追加 `-wal`，本引擎必须全程以只读模式打开源 `.db` 与同名 `-wal` 文件，绝不修改原目录任何文件。
- `db_storage` 包含 `contact`、`session`、`message_*`、`media_*`、`head_image`、`hardlink` 等多个加密数据库，每个独立 `.db` 文件都有自己的 16 字节 `salt`（位于文件头前 16B），需单独执行 PBKDF2-HMAC-SHA512（256,000 轮）。
- 解密产物与增量清单按账号隔离存放在工作目录下的 `accounts/<account_id>/db/` 与 `accounts/<account_id>/manifest.json`。

## 目标与非目标

**目标：**
- 以统一 `KeySet` 为入参（兼容单主密钥与按库相对路径映射的 Per-DB Key），实现与微信 4.x WCDB 参数一致的首页验证、全库解密与 `-wal` 增量帧合并。
- 支持覆盖 `db_storage` 全部加密库的多库并发解密、基于源 `.db` 与 `-wal` 双元数据的增量跳过，以及异常中断不污染已解密副本。

**非目标：**
- 不在本切片内处理进程内存密钥扫描（由 `add-key-provider` 负责）或业务表 SQL 查询（由 `add-message-db` 负责）。

## 关键技术决策

1. **统一 `KeySet` 抽象与首页快验接口**：在 `core-crypto` 定义 `KeySet` 入参结构（包含可选全局主密钥与按库相对路径索引的 `db_keys` 映射；解析时优先匹配按库密钥，未命中则回退全局主密钥）；拆分出低开销的 `verify_first_page(key, page0)` 函数，供 `core-key` 在校验候选密钥时直接做真库首页 HMAC-SHA512 校验。
2. **运行期 `-wal` 增量帧解密与合并**：检测到同名非空 `-wal` 时，以只读句柄按 SQLite WAL 32 字节文件头（校验魔数、页大小 4096 与 salt）和 24 字节帧头顺序解析各帧，根据帧头 `db_size > 0` 与累计校验和确认已提交帧边界并丢弃未提交尾部半帧；随后使用同库派生页密钥对每帧负载做 HMAC-SHA512 校验与 AES-256-CBC 解密，按 `pgno` 覆写合并到临时明文副本 `<name>.db.tmp`（第 1 页仍保持 `SQLite format 3\0` 明文头），使微信运行期未 checkpoint 的最新消息同步生效。
3. **账号隔离原子落盘与双元数据增量清单**：全库产物按相对路径结构落盘至 `accounts/<account_id>/db/`；增量清单写入 `accounts/<account_id>/manifest.json`，记录每个源库的 `(relative_path, db_byte_len, db_modified_secs, wal_byte_len, wal_modified_secs)`。临时副本写完并合并 `-wal` 后，必须通过 SQLite 文件头与 `PRAGMA quick_check`（或只读表查询）冒烟校验，再原子重命名覆盖目标明文库。
4. **无隐私合成测试**：在测试模块内置轻量加密页与 WAL 帧构造器，现场生成含多页、指定 `salt`、已提交/未提交 `-wal` 帧及 Per-DB Key 映射的 SQLCipher 4 样本文件，覆盖单键与 Per-DB 映射、WAL 帧合并、错误密钥、截断页与增量跳过分支。

## 风险与兜底

- **微信运行期写入竞争**：若读取瞬间遇源文件或 `-wal` 并发写入导致页 HMAC 或 WAL 尾部帧校验不一致，尾部未提交半帧按截断边界丢弃；若核心页或已提交帧校验失败，显式返回页/帧索引诊断错误且保留上一次可用明文副本，不静默输出残缺库。
