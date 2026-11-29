# 任务清单：add-key-provider

## 1. KeySet 模型与 Windows 最小权限只读扫描

- [x] 1.1 在 `core-key` 定义统一 `KeySet` 模型（兼容单主密钥、Per-DB Key 映射及可选离线 `v2_media_key`）、`zeroize` 内存擦除与 8 位 SHA-256 指纹全字段脱敏
- [x] 1.2 接入 `windows-sys` / `goblin`（或 PE 解析），实现 `Weixin.exe` 进程枚举与 `Weixin.dll` 静态特征提取
- [x] 1.3 实现 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 只读内存扫描与候选 32 字节密钥还原

## 2. 逐库 HMAC 验真闸门与账号隔离 DPAPI 保险库

- [x] 2.1 对接 `core-crypto` 首页 PBKDF2 与 HMAC-SHA512 验真闸门，完成全局键与按库 `db_keys` 逐库自检并剔除过渡态伪密钥
- [x] 2.2 实现基于 Windows DPAPI（`CryptProtectData` CurrentUser）的账号隔离保险库 `accounts/<account_id>/vault.dpapi`，支持本机多账号切换、手动指定离线 `xwechat_files` 目录导入与复用前自检

## 3. 降级通道、外部扩展协议与 CLI 探针

- [x] 3.1 实现 `ManualKeyProvider`，支持导入 64 位 Hex 单主密钥、Per-DB Key 映射及可选离线 V2 图片密钥
- [x] 3.2 实现扫描顶层工作目录 `providers/*/provider.json`（及安装目录）的外部 CLI 协议（`stdin`/`stdout` JSON 兼容返回单 `key_hex`、`db_keys` 映射表与可选 `v2_media_key` + 超时控制，严禁命令行参数传密钥）
- [x] 3.3 编写 `KeySet` 脱敏、逐库验真拦截、DPAPI 保险库与外部协议模拟单测，并在 `memotrace-cli` 实现 `scan-key` 子命令完成本机验证
