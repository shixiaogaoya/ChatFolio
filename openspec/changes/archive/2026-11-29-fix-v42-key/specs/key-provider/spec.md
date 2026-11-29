# Spec Delta: 微信 4.1.10+/4.2 Config.Cipher 只读扫描（key-provider）

## Purpose

为 `key-provider` 能力域补充纯 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`）只读权限的微信 4.1.10+/4.2 `com.Tencent.WCDB.Config.Cipher` 对象链结构化规则表、流式分块读取与旧版扫描兼容回退，同时在 DPAPI 保险库与外部扩展协议中保留密钥模式。

## ADDED Requirements

### Requirement: 纯 0x0410 只读 Config.Cipher 对象链规则表扫描
`core-key` 必须（MUST）在 `scanner.rs` 提供结构化 `ConfigCipherRule` 规则表（默认内置微信 4.1.10+/4.2 锚点字符串、对象链偏移与 XOR 掩码），并在仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`）只读权限下通过流式分块与随机只读读取定位 `Config.Cipher` 数据缓冲区、解码出候选 `raw_enc_key` 与可选 `salt`，按 `salt` 优先对照真实数据库首页执行 `HMAC-SHA512` 校验后生成按库 `db_keys`（标记 `KeyMode::RawEncKey`）的 `KeySet`。

#### Scenario: 扫描微信 4.1.10+/4.2 内存对象链并抵御大节区与干扰节点
- **WHEN** 目标进程或内存镜像中存在超过 32 MiB 的只读模块节区、多个包含 XOR 掩码加密 `x'<64hex><32hex>'` 的 `Config.Cipher` 节点以及干扰伪节点
- **THEN** 扫描器在不提升进程访问权限、不注入代码且不漏扫大节区的前提下解出全部有效按库 `raw_enc_key`，通过逐库首页 `HMAC-SHA512` 验真并剔除干扰节点，并在 `vault.dpapi` 往返中保留 `KeyMode::RawEncKey`

### Requirement: 新旧扫描路径优先与兼容回退及全路径强验真
只读扫描器必须（MUST）优先执行 `ConfigCipherRule` 对象链扫描；当未完整覆盖目标库或 0 命中时，必须（MUST）自动回退至传统 `x'...'` 标记与 ASCII 十六进制流式扫描（兼容 `RawEncKey` 与 `Passphrase`），且所有候选密钥在返回或写入 `vault.dpapi` 前必须（MUST）通过 `verify_keyset_against_db_storage` 强制逐库验真闸门。

#### Scenario: 无 Config.Cipher 对象时回退传统扫描与外部协议模式透传
- **WHEN** 运行在仅暴露传统内存 `x'...'` / 原始 32 字节密钥的旧版环境或外部 `KeyProvider` 返回带 `key_mode` / `db_key_modes` 的响应
- **THEN** 扫描器自动回退传统通道提取密钥并保留对应 `KeyMode`，所有密钥均经真实库首页 `HMAC-SHA512` 验真后放行
