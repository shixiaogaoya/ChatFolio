## 变更说明

- 对应 OpenSpec 切片（如有）：`openspec/changes/...`
- 变更内容与动机：

## 门禁与本地验证

提交前请确认以下本地检查结果（与 `.github/workflows/ci.yml` 对齐）：

- [ ] `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`
- [ ] `python -B scripts/ci/audit_redlines.py`
- [ ] `python -B -m unittest discover -s scripts/ci -p "test_*.py"`
- [ ] `npm run typecheck && npm run build`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`

## 红线与隐私自检

- [ ] 未向 `crates/core-*` 引入任何网络依赖或外连逻辑
- [ ] 未写入或修改微信 `xwechat_files` 源目录
- [ ] 仅使用合成测试数据，未提交真实 `wxid`、密钥、`.db`/`.dat`/`.silk` 或大体积二进制
