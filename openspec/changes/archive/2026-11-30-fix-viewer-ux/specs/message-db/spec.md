# Spec Delta: 会话折叠过滤收纳与桌面端二进制媒体 IPC 规范（message-db）

## ADDED Requirements

### Requirement: 过滤系统占位会话并识别折叠群聊标记
`core-db` 读取 `SessionTable` 与 `contact` 表时，必须（MUST）过滤所有以 `@placeholder_` 开头的系统占位会话记录（如 `@placeholder_foldgroup`），并可选读取 `contact.flag` 列（缺失时安全回退 `0`），当 `flag & 0x1000_0000 != 0` 时在 `ChatSession.is_folded` 与 `ViewerSessionDto.is_folded` 中标记为 `true`；前端会话列表在非搜索状态下必须（MUST）将折叠会话收纳为单条「折叠的聊天」分组入口并支持展开与返回。

#### Scenario: 过滤占位行并按 contact.flag 标记折叠会话
- **WHEN** `SessionTable` 包含 `@placeholder_foldgroup` 占位行，且 `contact` 表中部分会话 `flag` 包含 `0x1000_0000`（以及旧库缺少 `flag` 列场景）
- **THEN** `list_sessions` 返回结果中不包含 `@placeholder_` 开头行，带标记会话 `is_folded == true`，旧库安全回退 `false`，且前端非搜索状态下将折叠会话收纳至「折叠的聊天」入口

### Requirement: 桌面端二进制媒体 IPC 自定义协议放行与前端字节数组兼容
Tauri 桌面宿主配置 `src-tauri/tauri.conf.json` 的 `app.security.csp` 必须（MUST）在 `connect-src` 中放行 `ipc:` 与 `http://ipc.localhost` 以避免二进制响应退回文本化；前端 `normalizeBinaryResponse` 必须（MUST）同时兼容 `ArrayBuffer`、TypedArray 视图与 `0..255` 整数数组形式返回并供头像与缓存媒体渲染，拒绝非法数据类型。

#### Scenario: CSP 放行 ipc 协议且前端正确归一字节数组与 ArrayBuffer
- **WHEN** 桌面端加载头像或解码缓存媒体返回原生 `ArrayBuffer`、TypedArray 视图或 `postMessage` 回退数字数组
- **THEN** `normalizeBinaryResponse` 均能还原为合法 `ArrayBuffer` 生成可用媒体 Blob URL，不再因数组缺少 `.buffer` 属性导致图片/头像/语音全链路加载失败
