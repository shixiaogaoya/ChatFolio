# 任务清单：add-db-decrypt

## 1. 核心算法与首页快验

- [ ] 1.1 在 `core-crypto` 接入 `pbkdf2`、`hmac`、`sha2` 与 `aes`/`cbc` 依赖，实现 256,000 轮密钥派生与 `verify_first_page` 校验
- [ ] 1.2 实现单页 4096 字节 HMAC-SHA512 校验、AES-256-CBC 解密与首 16 字节写回 `SQLite format 3\0`

## 2. 并行调度、增量跳过与原子落盘

- [ ] 2.1 实现 `rayon` 多库并行解密管道，全程仅对源 `db_storage` 建只读句柄
- [ ] 2.2 实现临时文件写入、SQLite 冒烟校验、`os` 原子替换与 `.manifest.json` 增量跳过

## 3. 测试基线与 CLI 探针

- [ ] 3.1 编写合成 SQLCipher 4 加密库往返测试（覆盖多页、错误密钥、增量跳过与中断保护）
- [ ] 3.2 在 `memotrace-cli` 实现 `decrypt` 子命令并在本机微信 4.1.x 数据库上完成解密验证
