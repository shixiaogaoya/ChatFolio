# 设计：raw_enc_key 双模式直解与微信 4.1.10+/4.2 Config.Cipher 只读扫描

## 上下文与约束

- Windows 微信 `4.1.10+` / `4.2.x` 运行期内存中不再常驻单一 `passphrase` 或明文 `x'...'`，而是在 `Weixin.exe` 堆中保留多条 `com.Tencent.WCDB.Config.Cipher` 配置节点，其关联的数据缓冲区经 32 字节固定掩码循环 XOR 后呈现为 `x'<64hex_raw_enc_key><32hex_salt>'`；各库持有独立的 `raw_enc_key`，可直接作为 SQLCipher 4 的 `enc_key`，不再经过 256,000 轮 PBKDF2。
- 实测 `Weixin.dll`（`4.2.0.13`）包含锚点字符串的 `.rdata` 只读镜像区接近 60 MiB，且主业务进程可读虚拟内存总计逾 1 GiB；扫描器必须在保持 `0x0410` 最小只读权限前提下避免单次整进程大缓冲分配与大节区漏扫。
- `vault.dpapi`、`KeySet` JSON 与外部 `providers/` 协议须保持向后兼容，不能破坏已有无模式字段的输入。

## 目标与非目标

**目标：**
- 在 `core-crypto` 实现 `KeyMode`（`Auto` / `Passphrase` / `RawEncKey`）与 `DerivedDbKeys::from_raw_enc_key` / `resolve_for_first_page`，一次首页校验即决定单库 `enc_key` 与 `mac_key` 并通用于正文页及 `-wal` 合并。
- 在 `core-key` 实现可配置 `ConfigCipherRule` 规则表与流式分块/随机只读 `MemoryScanSource` 接口，实现纯 `0x0410` 对象链提取 + 逐库首页 `HMAC-SHA512` 验真与旧版回退。
- 在 `vault.dpapi` 与 `external.rs` 保留 `KeyMode`，避免复用保险库时反复触发 256,000 轮试错。

**非目标：**
- 不引入任何进程注入、Hook、调试器断点或驱动。
- 不修改微信源目录 `xwechat_files`、`db_storage` 或 `kvcomm`。

## 关键技术决策

1. **双模式 `KeyMode` 与微秒级优先探测**：
   - `KeyHex` 携带 `#[zeroize(skip)] mode: KeyMode`（默认 `Auto`），并提供 `from_raw_enc_*` 与 `from_passphrase_*` 显式构造器。
   - `DerivedDbKeys::resolve_for_first_page(key, first_page)` 在 `RawEncKey` 下仅执行 2 轮 `mac_key` 派生并校验第 1 页 HMAC；在 `Passphrase` 下执行 256,000 轮 PBKDF2；在 `Auto` 下优先尝试极快（微秒级）的 `RawEncKey` 验真，不通过再回退 `Passphrase`（避免误判也避免对 `raw_enc_key` 浪费 256,000 轮计算）。
   - `decrypt_to_temp_and_verify` 直接复用 `resolve_for_first_page` 产出的 `DerivedDbKeys`，使主库解密与 `merge_wal_into_decrypted_file` 自动支持两种模式。
2. **结构化 `ConfigCipherRule` 与流式只读扫描**：
   - `ConfigCipherRule` 将锚点串、`node_back_offset`、`config_ptr_offset`、`blob_object_offset`、`blob_ptr_offset`、`blob_len_offset`、`max_blob_len` 与 `xor_masks`（含空掩码明文兜底）抽离为规则表，内置 `4.1.10+`/`4.2` 默认规则。
   - `MemoryScanSource` 新增带默认实现的 `module_base_addr`、`read_at` 与 `visit_region_chunks`；`LiveWin32ScanSource` 以 256 MiB 为单区上限、4 MiB 分块 + 重叠窗流式读取进程内存，并将 PE `.rdata` 命中偏移通过 `module_base_addr + rva` 直接核验，降低扫描耗时与内存峰值。
   - 阶段 1 解码出 `(raw_enc_key, Option<embedded_salt>)` 后，优先对照 `salt` 吻合的未匹配 `.db` 首页执行 `KeyMode::RawEncKey` 验真，全部命中即止；未覆盖全库时进入阶段 2 回退传统 `x'...'` / ASCII hex 扫描并同样强制通过 `verify_keyset_against_db_storage` 验真闸门。
3. **向后兼容的序列化与保险库格式**：
   - `KeySet` JSON、`VaultPayloadSerDe` 与 `ExternalResponseRaw` 新增可选 `key_mode` / `master_key_mode` / `db_key_modes`（`#[serde(default)]`）；未显式指定时默认 `auto`，已有的测试 JSON 与旧版 `vault.dpapi` 无需迁移即可解析使用。

## 风险与兜底

- **微信后续小版本偏移或掩码漂移**：所有结构偏移与掩码均收敛在 `ScanRuleSet::config_cipher_rules` 列表中，可按版本追加多条规则依次尝试；全未命中时自动回退旧版扫描或返回 `SCAN_NOT_FOUND` 并引导手动导入 / 外部 `KeyProvider`。
- **微信运行期 `-wal` 并发写入竞争**：保持既有的源库解密前后元数据快照校验与临时文件原子重命名机制，遇到源库并发变更安全中止刷新并保留已有可用明文副本。
- **微信私有 FTS5 分词器虚表（`MMFtsTokenizer`）**：`*_fts.db` 包含依赖微信私有分词器的 FTS5 虚表，标准 SQLite 全库 `PRAGMA quick_check;` 会报错 `no such tokenizer: MMFtsTokenizer`；此时在工作目录内创建独占临时副本（绝不触碰源目录），将副本页头调整为回滚模式并仅剥离 `sqlite_master` 中 `rootpage = 0` 的虚表定义行后，对副本执行全库 `PRAGMA quick_check;` 并在退出或出错时立即删除副本，从而在不实例缺失扩展的前提下完整保留孤立页、共享页与 freelist 等整库结构检查。
