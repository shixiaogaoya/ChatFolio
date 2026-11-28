# 任务清单：add-key-provider

## 1. Windows 最小权限只读扫描

- [ ] 1.1 在 `core-key` 接入 `windows-sys` / `goblin`（或 PE 解析），实现 `Weixin.exe` 进程枚举与 `Weixin.dll` 静态特征提取
- [ ] 1.2 实现 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 只读内存扫描与候选 32 字节还原

## 2. 强自检与 DPAPI 保险库

- [ ] 2.1 对接 `core-crypto` 首页 HMAC 自检，剔除过渡态伪密钥并返回明确错误码
- [ ] 2.2 实现基于 Windows DPAPI（`CryptProtectData`）的本地密钥保险库、8 位 SHA-256 指纹脱敏与复用自检

## 3. 降级通道与 CLI 探针

- [ ] 3.1 实现 `ManualKeyProvider`（64 位 Hex 校验导入）与 `providers/*/provider.json` 外部 CLI 协议（`stdin`/`stdout` JSON + 超时控制）
- [ ] 3.2 在 `memotrace-cli` 实现 `scan-key` 子命令并在本机微信 4.1.x 进程上完成实测验证
