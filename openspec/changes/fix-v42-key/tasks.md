# 任务清单：fix-v42-key

## 1. core-crypto raw_enc_key 直解与双模式兼容

- [x] 1.1 在 `core-crypto` 新增 `KeyMode`（`Auto` / `Passphrase` / `RawEncKey`）、`ResolvedKeyMode`、`KeyHex` 显式模式构造器及 `KeySet` JSON 向后兼容模式字段
- [x] 1.2 在 `cipher.rs` 与 `pipeline.rs` 实现 `DerivedDbKeys::from_raw_enc_key` 与 `resolve_for_first_page` 自动/显式双模式判定，使主库解密、`-wal` 帧合并与 `verify_first_page*` 均支持双模式
- [x] 1.3 在 `test_support.rs` 补充合成 `raw_enc_key` 数据库与 `-wal` 构造器，并在 `sqlcipher_integration.rs` 补全双模式往返、混合 `KeySet` 与错误模式拒绝单测

## 2. core-key Config.Cipher 规则表与纯 0x0410 流式扫描

- [x] 2.1 在 `scanner.rs` 新增 `ConfigCipherRule` 结构化规则表（内置微信 4.1.10+/4.2 默认偏移与 XOR 掩码）及 `ScanRuleSet` 规则字段，提升单区上限至 256 MiB 并接入 `MemoryScanSource` 流式分块与 `read_at` 随机读
- [x] 2.2 实现 `Config.Cipher` 优先扫描（PE `RVA` 快速定位 + 全可读区兜底 + `salt` 优先逐库 `HMAC-SHA512` 验真）及未满命中时回退传统扫描的统一流式管道
- [x] 2.3 在 `vault.rs`、`external.rs` 与 `key_provider_integration.rs` 支持并测试 `KeyMode` 往返保留，新增合成 `Config.Cipher` 对象链多库扫描集成测试

## 3. 静态门禁与本机微信 4.2.0.13 + 系统 ffmpeg 真机验收

- [x] 3.1 通过 `openspec validate --all --strict --no-interactive`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor`
- [x] 3.2 在独立临时工作目录完成本机微信 `4.2.0.13` + 系统 `ffmpeg` 的 M0 真机部分验收（`scan-key` + `vault.dpapi`、`decrypt` 全库（`wal_frames_applied=0`，`-wal` 合并仅由合成单测覆盖）+ 增量跳过、`decode-media` V2/WxAM/语音 BLOB）并清理临时目录，同步勾选 `add-key-provider` 3.3、`add-db-decrypt` 3.2（`4.2.0.13`）与 `add-media-decode` 4.2
- [ ] 3.3 在存在待合并已提交帧（`wal_frames_applied>0`）的真机源库上完成 `-wal` 帧合并解密验证
