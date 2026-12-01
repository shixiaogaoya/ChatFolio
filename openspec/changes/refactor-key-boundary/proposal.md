# Proposal

## Why

- 降低公开主仓在 GitHub 面临的 DMCA §1201（反规避条款）合规风险：将直接涉及目标进程内存读取、硬编码对象链偏移与 XOR 反混淆掩码的内置扫描逻辑从公开主仓物理剥离。
- 将公开主仓的本地数据接入收敛为三条清晰、厂商中立且可审计的合规路径：① 已解密明文 SQLite 目录直连导入；② 手动导入单主/按库密钥及媒体密钥并走通用 SQLCipher 4 增量解密；③ 外部 `providers/*/provider.json` 本地插件协议（补齐可选离线表情密钥 `emoticon_key`），使自用场景可通过本地独立私有插件无缝复用现有引导与同步体验。

## What Changes

- **BREAKING** `crates/core-key`：移除全部内置进程内存扫描与 PE 特征分析实现（删除 `scanner.rs`、`MIN_PROCESS_READ_ACCESS`、`goblin` 依赖及 `win32_ffi.rs` 中全部 `OpenProcess`/`ReadProcessMemory`/`VirtualQueryEx`/`CreateToolhelp32Snapshot` FFI），仅保留通用 `KeyProvider` 契约、手填导入、`Windows DPAPI` 保险库、`ProcessTreeJob` 与外部 `providers/` 执行器。
- `crates/core-crypto`：在 `key.rs` 新增严格脱敏并实现 `Zeroize + ZeroizeOnDrop` 的 `OfflineEmoticonKey`（16 字节 AES-128-CBC 密钥 + 8 位 SHA-256 指纹），在 `KeySet` 新增向后兼容的可选字段 `emoticon_key: Option<OfflineEmoticonKey>` 并支持 `KeySet::from_json_str` 解析。
- `crates/core-key` & `crates/core-media`：扩展 `VaultPayloadSerDe`、`ManualKeyProvider` 与 `ExternalKeyProvider` 支持可选 `emoticon_key`；在 `AccountSourceKind` 新增 `PlaintextImport` 并保留旧版 `LocalProcess` 枚举反序列化兼容既有 `vault.dpapi`；`core-media` 新增 `resolve_and_verify_emoticon_key_with_offline` 支持以离线 `OfflineEmoticonKey` 兜底并经真实表情样本魔数头验真。
- **BREAKING** `crates/cli`：将 `scan-key` 重构为 `chatfolio-cli key` 子命令（仅保留 `--manual-key-stdin`、`--keyset-stdin`、`--provider <id> --confirm-provider`、`--list-providers` 与 `--load-vault`）；保留对旧 `scan-key` 参数的明确迁出提示与非零退出码；同步更新 `doctor` 文案。
- **BREAKING** `src-tauri` & `src/`：移除 `scan_account_key`、`cancel_key_scan` IPC 命令及前端进程扫描入口；新增 `import_plaintext_account` 命令支持直连已解密明文 SQLite 目录并写入隔离工作区 `accounts/<account_id>/db/`；扩展 `import_manual_key` 与 `VaultSummaryDto` 支持可选 `emoticon_key_hex` / `emoticon_key_fingerprint`；同步更新 `sync.rs`、`SetupWizardPanel.tsx` 与 `SyncManagerWorkspace.tsx` 为三入口中立引导与明文导入只读状态说明。
- 红线审计与文档同步：升级 `scripts/ci/audit_redlines.py`（及 `test_audit_redlines.py`）将 `OpenProcess`/`ReadProcessMemory`/`VirtualQueryEx`/`CreateToolhelp32Snapshot` 纳入全仓生产代码禁止清单，并同步更新 `AGENTS.md` 红线 #3、`openspec/config.yaml`、`docs/architecture.md` 与 `README.md` 去除进程扫 Key 描述与任何外部工具导流。

### 明确不做的边界

- 严禁在公开主仓编写、托管、预置或链接任何外部进程扫 Key 插件或第三方逆向提取工具。
- 不改动 `crates/core-crypto` 的 SQLCipher 4 核心页解密与 `-wal` 帧合并算法。
- 不在本切片移除 `crates/core-media` 现有的本机 `kvcomm` 统计读取兜底（本切片仅补齐 `OfflineEmoticonKey` 离线兜底；是否进一步剥离 `kvcomm` 另立切片评估）。
- 不包含 `add-rich-media`、视频/文件附件与 M6–M8 统计、年报及 AI 语料分析功能。

## Capabilities

### New Capabilities

<!-- 无新增独立能力域，本切片全部变更为既有能力域的契约收敛与增量扩展。 -->

### Modified Capabilities

- `key-provider`: 移除全部内置进程内存/PE 扫描 Requirement，更新统一 `KeySet`、外部 `KeyProvider` 协议、引导向导三通道与脱敏诊断码以纳入 `emoticon_key` 与中立边界，并新增公开主仓零进程内存读取审计守卫及已解密明文 SQLite 目录直连导入能力。
- `media-decode`: 新增离线表情密钥 `OfflineEmoticonKey` 通过 `KeySet` / `vault.dpapi` 兜底并经真实样本魔数头验真解码的能力要求。

## Impact

- **Affected Crates & Code**: `crates/core-crypto/src/key.rs`、`crates/core-key`（删除 `scanner.rs`，修改 `Cargo.toml`、`lib.rs`、`model.rs`、`win32_ffi.rs`、`manual.rs`、`external.rs`、`vault.rs`、`error.rs` 及集成测试）、`crates/core-media/src/emoji.rs`、`crates/cli/src/{main.rs,cmd_key.rs}`、`src-tauri/src/{lib.rs,commands.rs,setup.rs,sync.rs,viewer.rs,export.rs,error.rs}`、`src/{lib/tauri.ts,components/SetupWizardPanel.tsx,components/sync/SyncManagerWorkspace.tsx,lib/synthetic*.ts}`。
- **Affected CI & Docs**: `scripts/ci/audit_redlines.py`、`scripts/ci/test_audit_redlines.py`、`AGENTS.md`、`openspec/config.yaml`、`docs/architecture.md`、`README.md`。
- **Dependencies**: 从 `crates/core-key/Cargo.toml` 移除 `goblin` 及进程读取相关 `windows-sys` features。
