# Design

## Context

`ChatFolio` 当前在 `crates/core-key` 中内置了基于 Win32 `0x0410` 只读权限的进程内存扫描器（`scanner.rs`）、`goblin` PE 节区特征匹配及针对特定客户端内存结构（`Config.Cipher`）的偏移与 XOR 掩码常量。在公开 GitHub 仓库中直接分发此类内存提取与反混淆代码容易触发 DMCA §1201（反规避条款）下架风险。本设计通过物理剥离进程扫描代码、升级静态红线门禁并完善三条厂商中立的数据接入路径（明文直导、手动/JSON 密钥、外部 `providers/` 插件协议），在不影响既有 `core-crypto` SQLCipher 4 增量解密与浏览导出能力的前提下收敛合规边界（动机与范围详见 `proposal.md`）。

## Goals / Non-Goals

**Goals:**
- 从公开仓库彻底移除目标进程枚举、进程内存读取 API、PE 逆向扫描及硬编码偏移/掩码，并将禁令固化进 `scripts/ci/audit_redlines.py`。
- 将 `KeySet`、`vault.dpapi`、`ManualKeyProvider`、`ExternalKeyProvider` 与 `core-media` 打通，补齐可选 `emoticon_key`（`OfflineEmoticonKey`）以支持无本机 `kvcomm` 场景下的自定义表情离线解码。
- 新增 `import_plaintext_account` 与 `chatfolio-cli key` 入口，支持已解密明文 SQLite 目录零密钥直接导入与现有三通道中立引导体验。
- 保持对历史 `vault.dpapi`（含 `AccountSourceKind::LocalProcess` 及缺失 `emoticon_key_hex` 的 JSON）的无损向后兼容。

**Non-Goals:**
- 不在公开主仓编写、预置、托管或链接任何外部进程取 Key 插件。
- 不修改 `core-crypto` 的 SQLCipher 4 分页加解密与 `-wal` 合并算法。
- 不在本切片拆除 `core-media` 现有的本机 `kvcomm` 只读统计读取逻辑（仅为其补全离线 `OfflineEmoticonKey` 兜底路径）。

## Decisions

### 1. 数据流收敛为三条厂商中立的本地合规路径

剥离 `ReadOnlyMemoryScanner` 后，桌面端引导与 CLI 的数据接入收敛为三条独立路径：
1. **明文 SQLite 直连导入（`import_plaintext_account`）**：用户自备已解密明文库目录，后端校验非工作区/源目录重叠与核心表头（`SQLite format 3\0`）后，在 `ViewerState::acquire_write_guard` 保护下按白名单扩展/库名原子复制至 `accounts/<account_id>/db/`，写入 `manifest.json` 标记 `source_kind = "plaintext_import"`，无需生成 `vault.dpapi` 即可使用浏览、FTS 检索与多格式导出；增量同步页识别该标记并提示“需通过引导重新导入明文库以更新”。
2. **手动导入密钥（`ManualKeyProvider` / `import_manual_key`）**：用户手填或导入 `KeySet` JSON（单主密钥 / Per-DB 映射 / 可选 `v2_media_key` / 新增可选 `emoticon_key`），经 `core-crypto` 逐库首页 `HMAC-SHA512` 验真后写入 DPAPI 保护的 `vault.dpapi`。
3. **外部插件扩展（`ExternalKeyProvider` / `providers/*/provider.json`）**：主程序保持纯协议执行器角色，通过 `stdin` 传账号与 `db_storage` 上下文、`stdout` 读单行 JSON 响应（新增可选 `emoticon_key` 16B HEX 字段），强制经逐库 `HMAC-SHA512` 验真后才落盘 `vault.dpapi`；用户需在 UI 显式确认（`confirmed == true`）才允许拉起子进程。

- **备选方案**：完全剥离 `core-crypto` 仅支持明文库（即只做路径 1）。**不选原因**：会废除已验收的并行增量 SQLCipher 4 解密与 `-wal` 合并机制，导致桌面端与 CLI 无法配合外部标准 `provider.json` 实现一键增量同步。

### 2. `OfflineEmoticonKey` 与 `EmoticonKeySpec` 验真绑定设计

- 在 `crates/core-crypto/src/key.rs` 定义 `OfflineEmoticonKey([u8; 16])`，实现 `Zeroize + ZeroizeOnDrop` 与指纹脱敏 `Debug`/`Display`，避免将 `aes` 依赖泄漏给 `core-crypto`；`KeySet` 新增 `#[serde(default)] pub emoticon_key: Option<OfflineEmoticonKey>` 并兼容解析 `emoticon_key` / `emoticon_key_hex` 别名。
- `crates/core-media/src/emoji.rs` 新增 `resolve_and_verify_emoticon_key_with_offline(kvcomm_dir, wxid, offline_emoticon_key, sample_cipher)`：优先使用本机 `kvcomm` 派生候选并过样本魔数头校验；无 `kvcomm` 或未命中时回退用 `OfflineEmoticonKey` 构造 `EmoticonKeySpec::from_raw` 并经 `verify_emoticon_key_with_sample` 验证通过后才返回已绑定密钥，严禁跳过样本头校验。
- `src-tauri` 浏览与导出端通过 `read_vault_metadata_and_media_keys` 一次性解封 `v2_media_key` 与 `emoticon_key`（均包裹在生命周期受控的结构体内并在任务结束 `drop` 擦除），保留原 `read_vault_metadata_and_v2_key` 作为只取 V2 密钥的薄包装。

### 3. `win32_ffi.rs` 最小 `unsafe` 边界与 `audit_redlines.py` 升级

- 保留 `crates/core-key/src/win32_ffi.rs` 作为唯一 `#[allow(unsafe_code)]` 白名单文件之一，仅保留三项非进程扫描能力：① `Windows DPAPI`（`CryptProtectData` / `CryptUnprotectData` + `LocalAllocGuard` 清零释放）；② 外部 `KeyProvider` 子进程树 `JobObject` 超时强杀（`ProcessTreeJob`）；③ CLI 标准输入无回显密钥读取（`GetConsoleMode` / `SetConsoleMode`）。
- 彻底删除 `OpenProcess`、`ReadProcessMemory`、`VirtualQueryEx`、`CreateToolhelp32Snapshot`、`Module32FirstW`/`NextW`、`Process32FirstW`/`NextW` 调用，并从 `crates/core-key/Cargo.toml` 移除 `goblin` 及 4 个进程调试/内存 `windows-sys` features。
- 在 `scripts/ci/audit_redlines.py` 的 `WIN32_PRIVILEGE_PATTERNS` 中新增上述进程枚举与跨进程内存读取 API 检测，同步在 `AGENTS.md` 红线 #3 与 `openspec/config.yaml` 中将“最小只读进程权限”更新为“公开主仓零进程内存读取”。

### 4. 向后兼容与前端收敛策略

- **老用户保险库兼容**：`AccountSourceKind` 保留 `LocalProcess` 变体（仅用于反序列化既有 `vault.dpapi` 与 `discover_setup_accounts` 展示“历史本地扫描记录”），但新导入不再写入 `LocalProcess`。
- **CLI 命令兼容**：主入口由 `chatfolio-cli scan-key` 重命名为 `chatfolio-cli key`；当收到 `scan-key` 子命令时返回明确迁移错误提示并退出码非 0，避免静默失败。
- **前端引导去扫 Key**：`SetupWizardPanel.tsx` 移除扫描进度条、取消按钮与扫 Key 错误文案，调整为「明文库直连 / 手填或 JSON 密钥 / 外部插件」三标签或清晰分组卡片，且前端提示仅说明通用 `provider.json` 放置路径与协议要求，绝不出现任何外部工具名称或下载引导。

## Risks / Trade-offs

- **[Risk] 公开版用户缺乏内置自动取 Key 体验下降** → **Mitigation**: 通过清晰的引导文案支持三种低门槛本地路径（含直观的明文库目录直连与 `KeySet` JSON 粘贴），同时开放厂商中立 `providers/*/provider.json` 标准协议文档供用户对接合规本地工具。
- **[Risk] 既有用户在升级前已通过旧版生成的 `vault.dpapi` 反序列化失败** → **Mitigation**: `AccountSourceKind::LocalProcess` 保留在反序列化枚举中，`VaultPayloadSerDe::emoticon_key_hex` 使用 `#[serde(default)]`，并在单元测试中覆盖旧版 JSON / `vault.dpapi` 往返解析。
- **[Risk] 明文库直连导入时用户误选加密库、残缺目录或工作区自身子目录** → **Mitigation**: 校验路径规范化不与工作区及自身重叠、拒绝符号链接、校验至少存在可读 `SQLite format 3\0` 核心库并执行只读冒烟查询后才原子写入 `accounts/<id>/db/`。

## Migration Plan

1. 合并本切片前确认独立私有插件或测试工具不以任何形式进入公开主仓工作区或 Git 历史新提交；
2. 已有 `vault.dpapi` 用户升级后无需重建保险库，可继续使用 `run_initial_decrypt` 与增量同步，如需补充离线表情密钥可在引导向导重新导入或通过外部 `KeyProvider` 刷新；
3. 同步刷新项目 `README.md` 与 `docs/architecture.md`，消除面向特定客户端内存扫描的描述词条。
