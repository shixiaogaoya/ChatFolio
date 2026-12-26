# 安全政策（Security Policy）

**ChatFolio（语册）** 仅用于用户本地只读备份、浏览与离线导出本人拥有合法权限的微信 PC 4.x 聊天记录。我们高度重视本地数据安全与内存凭据保护。

## 安全与工程边界

本项目通过自动化静态审计脚本（[`scripts/ci/audit_redlines.py`](../scripts/ci/audit_redlines.py)）在每次 CI 构建中强制守卫以下边界：

1. **核心层严格零联网**：`crates/core-*`（解密、密钥、数据库、媒体解码、离线导出、本地统计）不包含任何 HTTP/TLS 网络依赖，所有聊天内容核心处理均在本地完成；仅 `src-tauri` 桌面宿主层可在用户显式开启并触发分析后，先经本地非聊天群过滤与隐私脱敏管道（内部仍带脱敏校验）再向本机推理服务（Ollama / LM Studio）或自填 BYOK 云端 HTTPS 接口发送脱敏文本。
2. **微信原目录严格只读**：绝不写入、锁定或修改 `xwechat_files` 原目录，所有副本、索引与缓存隔离存放在用户指定的工作目录或便携目录内。
3. **最小只读权限与零注入**：本机内存扫 Key 严格限定 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`），严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码。
4. **本地密钥擦除与脱敏**：密钥仅于内存短期持有并经 `zeroize` 擦除；持久化使用 Windows DPAPI（`vault.dpapi` 与 `ai-api-key.dpapi`）；日志、错误信息与 CLI 仅输出 8 位 SHA-256 指纹。
5. **随包组件与签名更新**：桌面端自动更新与 AI 对话分析工作台默认均关闭；启用更新时按完整版与纯净版（Lite）各自独立轨道强制校验 `minisign` 签名与 HTTPS 端点；AI 分析对非回环远端端点强制 HTTPS；完整版随包分发的裁剪版 LGPL FFmpeg 在 CI 期经不可变 `SHA-256` 清单与 `-buildconf` 校验注入，纯净版支持自动探测系统 `PATH` 或手动指定路径。

## 支持的版本

| 版本 | 是否接受安全更新 |
| :--- | :--- |
| `0.8.x`（当前主线） | 支持 |

## 报告安全漏洞

如发现潜在安全漏洞、越界权限、敏感信息泄露或校验绕过风险，**请勿直接在公开 Issue 中披露细节**，请通过以下任一私密渠道反馈：

1. **GitHub Security Advisories（推荐）**：在仓库 **Security → Advisories → Report a vulnerability** 提交私密报告；
2. **邮件联系**：发送至维护者邮箱 `94xiaogaoya@gmail.com`（标题建议包含 `[ChatFolio Security]`）。

> [!CAUTION]
> 提交任何漏洞说明或缺陷反馈前，请务必移除或脱敏真实 `wxid`、微信号、数据库文件、密钥、`kvcomm` 文件及含个人用户名的本地绝对路径。
