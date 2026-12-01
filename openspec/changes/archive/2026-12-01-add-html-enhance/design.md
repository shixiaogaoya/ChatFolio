# 设计：add-html-enhance

## 1. 纯 `file://` 跨月与全会话检索架构

`file://` 协议下浏览器禁止 `fetch`/`XMLHttpRequest` 读取同级本地文件，所有跨月/全会话搜索继续基于 `<script src="...">` JSONP：

1. **串行去重分片队列（`ensureChunkLoaded`）**：
   - 将原先会替换旧 `<script data-chunk-loader>` 节点的设计升级为 `chunkQueue` 串行队列 + `inFlightChunkWaiters[key]` 去重表。
   - 每个脚本标签加载前严格通过 `isSafeChunkPath` 正则校验，加载完成或出错后立即移除 `<script>` 节点并驱动下一个分片加载，确保快速切月或全会话搜索时回调不丢失。
2. **多范围检索与协作取消**：
   - 工具栏提供三种检索范围：`month`（仅当前月，保持实时输入过滤）、`session`（当前会话跨月）与 `account`（当前账号全会话）。
   - 执行跨月/全会话扫描时在结果面板实时展示 `正在检索第 X / Y 个分片`，支持点击“停止检索”通过递增 `searchRunId` 中止剩余分片读取，并按命中会话、月份、时间、发送者与 `<mark>` 高亮摘要列表展示，点击结果直达目标会话、月份并滚动高亮消息行。

## 2. 日期时间轴、月历快速跳转与引用定位

1. **月度 `days` 索引与日历视图**：
   - 在 `ManifestMonthEntry` 中增加 `days: Vec<ManifestDayEntry>`（按东八区 `YYYY-MM-DD` 升序聚合当月每日消息条数，`"unknown-date"` 置末尾）。
   - 前端读取 `manifest.js` 后即可渲染可折叠 7 列月历网格与当前月快捷日期条，点击有消息的日期可在跨月时自动加载目标分片并滚动到对应 `.date-divider[data-date]`。
2. **轻量级精准引用索引 `quote_target_months`**：
   - 仅当某条消息是 `Quote` 且其 `quoted_server_id` 在同一会话已导出消息中存在时，才将该 `(server_id -> month)` 映射写入 `ManifestSessionEntry::quote_target_months`，避免无谓膨胀 `manifest.js`。
   - 点击引用卡片上的“定位原文”时记录 `lastJumpOrigin` 并提供“返回引用位置”横条；若原消息跨月则在加载目标月份分片后滚动并高亮；若 `quoted_server_id` 不在导出范围则明确提示不在本次导出范围内或已缺失。

## 3. 微信内置 `[表情]` 一致渲染与 DOM 安全红线

- 将桌面端 `src/components/viewer/wechatEmoticons.tsx` 全量 210+ 条中英文映射（含 `[微笑]`、`[捂脸]`、`[Doge]` 等）内嵌于本地模板脚本。
- 通过 `appendWechatRichText` 正则切分，仅使用 `document.createTextNode` 与 `<span class="wx-emoji" role="img" title="...">` 构造节点；模板全文零 `innerHTML`、`outerHTML`、`document.write` 及外部 `http://`/`https://` 字符串字面量。

## 4. 动图、视频封面与合并转发子媒体联动

- `ExportMediaRef` 新增 `poster_path: Option<String>`：视频原文件解码成功且开启图片选项时，顺带提取本地视频缩略图写入 `assets/` 作为 `poster_path`，HTML `<video>` 直接设置 `poster` 并支持在媒体灯箱中进行视频播放（关闭时停止并清空 `src`）与画廊上一项/下一项切换；GIF/WebP 表情标注 `"动图"` 并支持点击放大与保存。
- `ExportForwardedItem` 新增 `media: Option<ExportMediaRef>`：在 `common.rs` 收集阶段对合并转发内层图片、表情、视频、文件递归解析并写盘去重，在弹窗 `renderForwardItems` 中直接展示内嵌图/动图（可点开灯箱）、视频播放或附件下载链接。
