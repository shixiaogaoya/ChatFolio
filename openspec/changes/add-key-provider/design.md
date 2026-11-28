# 设计：分级密钥获取与 DPAPI 保险库

## 上下文与约束

- 微信 4.1.x 主账号运行时密钥常驻内存，但小号/空账号或特定小版本可能只读扫描 0 命中；同时产品需支持本机多账号切换以及手动指定离线 `xwechat_files` 备份目录导入（该场景下可能缺少本机 `kvcomm` 文件，需要可选保存离线 V2 图片密钥作为兜底）。
- 进程句柄严禁申请 `PROCESS_ALL_ACCESS`，仅允许 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`，严禁包含 DLL 注入或调试器代码。
- 任何密钥明文（单主密钥、Per-DB Key、离线 V2 图片密钥）严禁出现在日志文件、界面文本、错误堆栈或命令行参数中。

## 目标与非目标

**目标：**
- 以统一 `KeySet` 抽象承载单主密钥、按库独立密钥映射（Per-DB Key）及可选离线 V2 图片密钥。
- 主通道通过静态特征提取 + 只读内存扫描获取候选密钥，所有获取路径均通过真实库首页 PBKDF2 与 HMAC-SHA512 验真闸门。
- 提供账号隔离的 `accounts/<account_id>/vault.dpapi` 本地加密保险库、手动填 Key 入口与标准 `providers/` CLI 扩展协议。

**非目标：**
- 不在主仓库内实现 Frida/INT3 断点或 DLL 注入器（此类能力仅作为可选外部扩展按协议接入）。

## 关键技术决策

1. **统一 `KeySet` 抽象与全字段脱敏**：在 `core-key` 与 `core-crypto` 对齐 `KeySet` 模型（含可选 `master_key`、按相对路径映射的 `db_keys` 与可选离线 `v2_media_key`）；内部使用 `zeroize` 在释放时擦除明文，对外调试与错误输出仅暴露 8 位 SHA-256 指纹或脱敏占位符。
2. **可配置特征规则表**：将 `Weixin.dll` 静态特征与内存匹配规则抽离为结构化规则定义，降低微信小版本更新后的适配成本。
3. **统一 `verify_first_page` 验真闸门**：只读扫描、手动导入、外部 CLI 三条路径在返回 `KeySet` 前，必须调用 `core-crypto` 对对应真实数据库首页执行 PBKDF2 与 HMAC-SHA512 校验（全局键校验目标账号 `contact.db` 或首个可用库，`db_keys` 映射逐一校验各自对应的目标库），有效屏蔽登录过渡态伪密钥与错误映射。
4. **账号隔离 DPAPI 保险库与离线导入**：加密缓存使用 Windows DPAPI（`CryptProtectData` CurrentUser 作用域）保存在 `accounts/<account_id>/vault.dpapi`；支持本机多账号切换与手动指定离线 `xwechat_files` 目录导入，历史缓存加载复用前须重新过一次对应真实库首页 HMAC 自检。
5. **`providers/` 标准 `stdin`/`stdout` JSON 协议**：主程序扫描顶层工作目录 `providers/*/provider.json`（及安装目录），用户显式确认后拉起对应子进程，经 `stdin` 传入账号上下文 JSON（`account_id`、`wxid`、`db_storage_dir`、目标库相对路径清单），从 `stdout` 读取单行 JSON 响应，兼容解析单 `key_hex`、`db_keys` 映射表及可选离线 `v2_media_key`，并校验超时与退出码；严禁通过命令行参数传递密钥。

## 风险与兜底

- **只读扫描 0 命中**：返回明确的 `SCAN_NOT_FOUND` 诊断码，提示用户确认微信是否已完整登录，或切换手动导入 `KeySet` / 外部 `KeyProvider`。
- **缓存失效或跨账号错配**：DPAPI 解密出的历史 `KeySet` 在投入使用前必须重新执行首页 HMAC 自检，遇微信换号、重装或升级失效时自动淘汰对应账号缓存并提示重新获取。
