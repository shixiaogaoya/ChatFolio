# 任务清单：add-db-decrypt

## 1. KeySet 抽象、核心算法与首页快验

- [x] 1.1 在 `core-crypto` 定义统一 `KeySet` 模型（兼容单主密钥与按库相对路径映射的 Per-DB Key），接入 `pbkdf2`、`hmac`、`sha2` 与 `aes`/`cbc` 依赖，实现 256,000 轮密钥派生与 `verify_first_page` 校验
- [x] 1.2 实现单页 4096 字节 HMAC-SHA512 校验、AES-256-CBC 解密与首 16 字节写回 `SQLite format 3\0`

## 2. WAL 帧合并、并行调度与账号隔离落盘

- [x] 2.1 实现 SQLite `-wal` 32 字节文件头与 24 字节帧头顺序解析、已提交边界判定、帧页 HMAC/AES 解密及临时副本页覆写合并
- [x] 2.2 实现 `rayon` 多库并行解密管道，覆盖 `db_storage` 下全部需要解密的加密库（含 `contact`、`session`、`message_*`、`media_*`、`head_image`、`hardlink` 等），全程仅建只读句柄
- [x] 2.3 实现产物落盘至 `accounts/<account_id>/db/`、SQLite 文件头与 `PRAGMA quick_check`/只读冒烟校验、原子重命名覆盖及 `accounts/<account_id>/manifest.json`（同时追踪源 `.db` 与同名 `-wal` 大小和修改时间）增量跳过

## 3. 测试基线与 CLI 探针

- [x] 3.1 编写合成 SQLCipher 4 加密库往返测试（覆盖多页、Per-DB Key 映射、已提交/未提交 `-wal` 帧合并、错误密钥、增量跳过与中断保护）
- [x] 3.2 在 `memotrace-cli` 实现支持单键或 `KeySet` 配置入参的 `decrypt` 子命令并在本机微信 4.2.0.13 数据库上完成全库解密验证
- [ ] 3.3 在本机微信 4.1.x 数据库上完成解密验证（含真机 `-wal` 已提交帧合并）
