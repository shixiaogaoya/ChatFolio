# 提案：`add-key-rules`

## 背景与动机

微信 PC 4.x+ 客户端随小版本升级可能调整 `Weixin.dll` 内的 `Config.Cipher` 对象链偏移、XOR 掩码或进程/模块名称。如果所有 `ConfigCipherRule`、`PeFeatureRule` 与 `MemoryMarkerRule` 均硬编码于源码中，用户遇到小版本偏移微调时必须等待完整发版才能重新适配；同时，部分用户已通过外部工具或既定流程导出解密后的明文 SQLite 数据库目录，缺乏不经 `vault.dpapi` 扫 Key 的互补导入入口。

## 目标与范围

1. **可外置 JSON 扫 Key 规则表（`core-key` / `cli` / `src-tauri`）**：
   - 支持从 `<workspace>/key-rules/*.json`、`<install_dir>/key-rules/*.json` 及显式 `--rules <file-or-dir>` 加载结构化 `ExternalKeyRulePack`（`schema_version = 1`），严格校验字段、边界与符号链接后按 `Explicit > Workspace > InstallDir > BuiltIn` 优先级覆盖合并，坏文件在自动扫描目录仅告警不阻断内置规则。
2. **脱敏版本探测诊断（`core-key` / `cli doctor` / `src-tauri` / `src`）**：
   - 纯 Rust 只读解析 PE `.rsrc` 节区 `VS_FIXEDFILEINFO` 提取脱敏版本号与 8 位 `PE SHA-256` 指纹，结合 `ScanRuleSet` 报告 `PeFeatureRule` 与 `ConfigCipherRule` 兼容命中情况；严禁泄露磁盘绝对路径、用户名、PID 明细或明文密钥。
3. **已解密明文 SQLite 目录直导（`cli` / `src-tauri` / `src`）**：
   - 新增 `chatfolio-cli import-plaintext` 与桌面 IPC `import_plaintext_db_dir`，只读校验 `SQLite format 3\0` 魔数与微信核心表（拒绝加密库与工作区重叠目录），64 KiB 流式原子复制至工作区账号隔离 `db/` 并落盘 `plaintext_import.json`，全面打通直导账号在浏览、全文检索、同步概览与离线导出中的只读使用体验。

## 红线与非目标

- 维持 `crates/core-*` 核心层零联网、源目录严格只读、`0x0410` 最小进程读取权限、`Win32` FFI 以外 `#![deny(unsafe_code)]` 与无明文密钥落盘/回显红线。
- 不支持读取未知格式非 SQLite 二进制或直接原地引用未拷贝到工作区隔离目录的外部明文库。
