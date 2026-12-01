# exporter 增量规范：add-html-enhance

## Purpose

为纯 `file://` 协议离线分片 HTML 归档增强跨月与全会话 JSONP 搜索、日期时间轴与月历快速跳转、引用消息定位原文、微信内置 `[表情]` 一致离线渲染，以及动图表情、视频封面和合并转发子媒体联动能力。

## ADDED Requirements

### Requirement: 离线 HTML 跨月与全会话 JSONP 检索
离线 HTML 浏览页 MUST 提供基于安全串行 JSONP 队列分片加载的跨月与全会话离线检索能力，兼容 `file://` 双击直开且零网络请求；检索范围 MUST 支持「当前月份」（实时过滤）、「当前会话跨月」与「当前账号全会话」，在多Chunk检索过程中展示分片加载进度并允许随时中止，结果列表 MUST 支持纯 DOM 安全文本与 `<mark>` 高亮摘要展示，点击命中条目后自动切换目标会话与月份并平滑滚动高亮定位到原消息节点。

#### Scenario: 在 file:// HTML 页面跨月及全会话搜索并点击命中结果定位消息
- **WHEN** 用户在导出的离线 HTML 页面选择「当前会话跨月」或「当前账号全会话」搜索关键词并执行检索，随后点击任意一条命中结果
- **THEN** 串行 JSONP 队列依次安全加载尚未缓存的目标分片（可随时中止且所有 `<script src>` 均通过 `isSafeChunkPath` 校验），命中结果以纯 DOM 节点展示，点击后自动切换到对应会话和月份分片并将目标消息平滑滚动至视野中央与闪烁高亮

### Requirement: 离线 HTML 日期时间轴、月历跳转与引用定位原文
`ManifestMonthEntry` MUST 携带按东八区（UTC+8）自然日聚合的 `days`（`date` 与 `count`）列表，离线 HTML 浏览页 MUST 在消息流中插入 `YYYY-MM-DD` 日期分隔线并提供可折叠月历网格与当前月快捷日期条以一键跨月跳转至指定日期；`ManifestSessionEntry` MUST 针对存在导出目标的引用消息构建精确映射 `quote_target_months`，HTML 浏览页 MUST 在引用气泡中提供「定位原文」与「返回引用位置」操作（支持同月及跨月切换与高亮，目标不在导出范围时给出诚实说明）。

#### Scenario: 通过月历跳转日期及跨月点击引用气泡定位原文
- **WHEN** 用户打开离线 HTML 的日历面板点击含消息的日期，或点击 `2026-12` 月分片中引用 `2026-11` 消息的「定位原文」按钮及之后的「返回引用位置」
- **THEN** 页面按 `days` 索引加载对应月份分片并精准滚动至目标日期或跨月原消息高亮显示，点击「返回引用位置」可回到原引用气泡；若 `quoted_server_id` 不在导出范围则诚实提示原消息未在导出范围内或缺失

### Requirement: 离线 HTML 微信内置文本表情一致渲染
离线 HTML 静态模板 MUST 内嵌与桌面端 `wechatEmoticons.tsx` 一致的微信内置中英文 `[表情]` 到 Unicode 字符离线映射表（零外部图片或 CDN 请求），并通过纯 `document.createTextNode` 与受控 `<span>` 节点安全渲染普通文本、引用正文及被引用片段、语音转文字、系统消息、合并转发子摘要与搜索高亮片段，严禁使用 `innerHTML`、`outerHTML` 或 `document.write`。

#### Scenario: 渲染包含内置中英文表情和脚本注入载荷的文本消息
- **WHEN** 导出消息正文、引用内容或合并转发摘要中同时包含 `[微笑]`、`[捂脸]`、`[Doge]` 等内置表情与 `</script><img onerror=alert(1)>`
- **THEN** 内置表情以带 `title` 和 `aria-label` 的 `<span class="wx-emoji">` 安全呈现，未映射 `[...]` 与潜在脚本标签全部作为纯文本节点输出且模板中零 `innerHTML` 调用

### Requirement: 离线 HTML 动图表情、视频封面与合并转发子媒体联动
`ExportMediaRef` MUST 支持向后兼容的 `poster_path` 字段以便在完整视频成功解码且允许图片时附带本地缩略图作为 `<video poster>`；`ExportForwardedItem` MUST 支持可选 `media` 字段并在收集阶段对合并转发内部的图片、表情、视频与文件附件执行受控递归离线解析与去重统计；离线 HTML 浏览页 MUST 为 GIF/WebP 动图标记「动图」徽章与下载链接，支持升级版图片/视频双模式灯箱与当月视觉媒体画廊切换（关闭时立即停止播放），并在合并转发详情弹窗中安全渲染子媒体预览与下载链接。

#### Scenario: 浏览带封面的视频、GIF 动图与包含子媒体的合并转发记录
- **WHEN** 在开启视频与文件开关导出包含 GIF 动图、带缩略图视频及含图片/附件子项的 `MergedForward` 会话后打开离线 HTML
- **THEN** GIF 动图带「动图」标识并可放大灯箱及保存；视频 `<video>` 附带本地 `poster` 封面且支持进入/退出灯箱播放；合并转发弹窗直接内嵌安全相对路径的图片缩略图或附件下载链接且不发起任何外部请求
