# fix-viewer-ux：修复媒体 IPC 渲染失败、折叠会话收纳、精简界面文案与导出默认目录

## 为什么需要本次修复

真机安装版实测暴露出四类影响可用性的问题：

1. **媒体 IPC 通道与二进制解码失配**：`src-tauri/tauri.conf.json` 的 CSP 未显式放行 `ipc: http://ipc.localhost`，导致 Tauri 自定义协议回退为 `postMessage` 并将原始字节序列化成 JSON 数字数组；前端 `BlobUrlPool.setBytes` 直接调用 `bytes.slice().buffer` 得到 `undefined`，最终头像、聊天图片、表情与语音全链路渲染失败。
2. **折叠的聊天未收纳**：真实 `session.db` 含有 `@placeholder_foldgroup` 占位行，且被折叠群由 `contact.flag` 第 28 位（`0x10000000`）标记；当前未过滤占位行也未按标记收纳，导致所有折叠群直接展开在主列表中。
3. **默认导出目录缺失**：桌面端导出页面初始输出目录为空，每次需要手工选择。
4. **界面文案开发术语过多**：侧边栏与各功能页暴露了过多内部架构术语、配置文件名、切片编号与开发状态徽标，视觉干扰大。

## 变更范围

- **媒体 IPC 修复**：放行 `tauri.conf.json` CSP 中的 `ipc: http://ipc.localhost`，并在前端 `src/lib/tauri.ts` 统一用 `normalizeBinaryResponse` 兼容 `ArrayBuffer`、TypedArray 视图与数字数组三种返回形态。
- **折叠群聊过滤与收纳**：`core-db` 读取 `contact.flag`（缺省回退 `0`）、过滤 `@placeholder_` 占位行并标记 `ChatSession.is_folded`；`src-tauri` 透传 `is_folded`；前端 `SessionListPane` 在非搜索状态下按折叠会话最新时间戳收纳为「折叠的聊天」虚拟入口，点击进入子视图或返回，搜索时平铺检索。
- **导出默认目录**：`src-tauri` 新增 `get_default_export_dir` 返回系统下载目录下的 `MemoTrace-Export`；前端按 `html`/`markdown`/`json` 自动填充且不覆盖用户手动修改的路径。
- **界面文案精简**：移除调试性质的底座状态页与宿主连接/分片徽标，精简设置、引导、检索、同步、导出与更新器页的用户可见文案。

## 不在本次范围

- 不修改任何核心解密算法与微信 `xwechat_files` 只读策略；
- 不涉及真实个人库诊断或发布正式签名 `v0.1.0`。
