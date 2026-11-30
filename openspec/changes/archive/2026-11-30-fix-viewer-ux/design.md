# 设计说明：fix-viewer-ux

## 1. 媒体二进制 IPC 与兼容归一

- **CSP 修复**：在 `src-tauri/tauri.conf.json` 的 `app.security.csp` 中增加 `connect-src 'self' ipc: http://ipc.localhost;`，使 WebView2 上的 `fetch("http://ipc.localhost/...")` 走 Tauri 自定义协议通道直接返回 `ArrayBuffer`。
- **防御式归一函数 `normalizeBinaryResponse(raw: unknown): ArrayBuffer`**：
  - `raw instanceof ArrayBuffer` 直接返回；
  - `ArrayBuffer.isView(raw)` 切片拷贝出独立 `ArrayBuffer`；
  - `Array.isArray(raw)` 校验每项为 `0..255` 安全整数后构造 `Uint8Array.from(raw).buffer`（兼容回退通道或特殊宿主环境）；
  - 其他形态抛出结构化 `AppError { code: "INVALID_RESPONSE", message: "媒体数据格式无效" }`。
- `getContactAvatar`、`readCachedMedia` 与 `BlobUrlPool.setBytes` 统一经此函数归一化。

## 2. 折叠群聊数据流与交互收纳

- **Rust 模型扩展**：
  - `crates/core-db/src/model.rs` 新增常量 `CONTACT_FLAG_FOLDED: i64 = 0x1000_0000`，为 `ContactInfo` 增加 `#[serde(default)] pub flag: i64`，为 `ChatSession` 增加 `#[serde(default)] pub is_folded: bool`。
  - `crates/core-db/src/reader.rs`：`load_contacts` 可选查询 `flag` 列（缺省为 `0`）；`list_sessions` 跳过 `session_id.starts_with("@placeholder_")` 的占位记录，并根据联系人 `flag & CONTACT_FLAG_FOLDED != 0` 赋值 `is_folded`。
  - `src-tauri/src/viewer.rs` 的 `ViewerSessionDto` 透传 `is_folded: session.is_folded`。
- **前端虚拟收纳**：
  - `SessionListPane` 维护 `showFolded` 状态（默认 `false`）。
  - 无搜索词且 `!showFolded` 时：过滤掉 `is_folded === true` 的会话，若数量大于 0，则在列表对应其最大 `last_timestamp` 的位置插入唯一虚拟行 `key = "__fold_group__"`（不参与 `onSelectSession` 与选中高亮），显示「折叠的聊天」、折叠会话数及最新折叠会话标题与摘要预览。
  - 点击「折叠的聊天」进入折叠列表（顶部提供「← 折叠的聊天 (N)」返回主列表）；输入搜索关键字时跨全量会话（含折叠会话）平铺过滤。

## 3. 导出默认下载目录

- `src-tauri/src/commands.rs` 新增 `get_default_export_dir(app: tauri::AppHandle)`：调用 `app.path().download_dir()` 拼接 `MemoTrace-Export` 返回（不提前在磁盘建空目录）。
- `ExportWorkspace` 在桌面端挂载后拉取默认基目录，当用户未填写目录时填充 `<base>/<html|markdown|json>`；切换页签仅当当前路径仍等于上一格式默认路径时联动切换。

## 4. 界面精简原则

- 移除非用户向导航（底座状态页）与顶部宿主连接状态徽标，设置页移至导航末位并默认聚焦聊天或引导页。
- 剥离技术术语（分片数、配置键名、crate 名称、切片代号、`IPC`/`Blob URL`/`sidecar` 等）与冗长段落说明，保持操作清晰且错误码及校验逻辑完整不变。
