# 任务清单：add-html-enhance

## 1. OpenSpec 规范与数据模型扩展
- [x] 完成 `add-html-enhance` 的 `proposal.md`、`design.md`、`specs/exporter/spec.md` 与 `tasks.md` 并通过严格校验
- [x] 在 `crates/core-export/src/model.rs` 为 `ExportMediaRef` 增加向后兼容 `poster_path`，为 `ExportForwardedItem` 增加可选 `media` 字段

## 2. 导出媒体解析与 JSONP 清单索引增强
- [x] 在 `crates/core-export/src/assets.rs` 与 `common.rs` 实现视频封面 `poster_path` 提取及 `MergedForward` 子项递归媒体解析与统计
- [x] 在 `crates/core-export/src/html.rs` 为 `ManifestMonthEntry` 增加 `days` 日期统计并为 `ManifestSessionEntry` 增加精准 `quote_target_months` 引用目标月映射

## 3. 离线 HTML 浏览页交互与微信表情一致渲染
- [x] 新建 `crates/core-export/src/html_template.rs`，实现串行 JSONP 分片加载队列与跨月/全会话离线检索（含进度、停止与点击跳转高亮）
- [x] 实现日期时间轴分隔线、可折叠月历快速跳转、引用定位原文与一键返回提示
- [x] 同步嵌入微信内置全量 `[表情]` 纯 DOM 映射渲染，并增强动图标签、视频封面/影院灯箱、画廊切换与合并转发子媒体联动

## 4. 集成测试与全量门禁验证
- [x] 在 `crates/core-export/tests/html_export_tests.rs` 补充跨月引用、日历索引、微信表情、GIF 动图、视频封面及合并转发子媒体测试，并执行 Node.js 脚本语法检查
- [x] 完成 OpenSpec 严格校验、红线审计、`scripts/ci` 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用真实导出的离线包在 Windows Chrome / Edge / Firefox 通过 `file://` 双击打开验证跨月搜索、日历跳转、引用定位与音视频动图播放
