# 设计：集成 Tauri 签名检查更新、代理脱敏与便携模式保护

## 上下文与约束

- 承接 `init-tauri-shell` 与 `add-setup-wizard` 建立的 `GlobalConfig`（含 `update_check_enabled: bool` 默认 `false`、`proxy_url: Option<String>`）与 Tauri v2 宿主架构（业务动机与不做边界见 `proposal.md`）。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` 强约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 严禁引入任何网络 crate 或外连代码；仅 `src-tauri` 宿主集成 `tauri-plugin-updater`。
  2. 更新检查与下载全程不触碰微信 `xwechat_files` 源目录，不访问 `vault.dpapi` 或任何解密密钥材料。
  3. 不涉及进程权限或 `unsafe` FFI 改动。
  4. 严禁任何 minisign 私钥、代理真实凭据或测试二进制入库；离线单测全部零外网执行。
  5. 保持基础 `src-tauri/tauri.conf.json` 不含 `createUpdaterArtifacts`，不干扰日常本地编译与测试。

## 模块边界与数据流

### 1. 宿主更新状态机与安全防线（`src-tauri/src/updater.rs`、`error.rs`、`commands.rs`、`lib.rs`）

- **配置解析与 minisign 公钥校验**：
  - 按优先级读取公钥与端点：1) `app.config().plugins` 中的 `updater` 配置段（`pubkey_source = "tauri_config"`）；2) 编译期注入环境变量 `option_env!("MEMOTRACE_UPDATER_PUBKEY")` 与端点配置（`pubkey_source = "compile_env"`）；否则 `pubkey_source = "none"`。
  - 公钥校验拒绝空字符串、明显占位符（如含 `REPLACE_ME`、`<`、`>`、`TODO`）及非法 base64 minisign 格式（解码后须符合 minisign 公钥结构）；端点列表要求非空且使用合法 HTTPS URL。
  - 任一条件不满足时判定 `configured = false`，宿主照常启动不崩溃；调用 `check_for_updates(manual=true)` 返回 `UpdateCheckResultDto { status: "not_configured", ... }`；调用 `download_and_install_update` 返回 `AppError` `UPDATER_NOT_CONFIGURED`，绝不跳过 minisign 验签。
- **开关控制、并发互斥与取消机制（`UpdaterState`）**：
  - 持有并发忙碌锁/状态标志（防止检查与下载重入，冲突返回 `UPDATER_BUSY`）、取消令牌 `AtomicBool` 与最近一次检查结果缓存（`PendingUpdate`，含 `tauri_plugin_updater::Update` 与检查时的版本/代理快照）。
  - `check_for_updates(CheckUpdateInput { manual })`：当 `!manual && !cfg.update_check_enabled` 时**在触网前**立即返回 `status = "disabled"`；当 `!configured` 时立即返回 `status = "not_configured"`；通过后推送 `phase = "checking"` 进度事件，配置代理后请求签名元数据并缓存可用 `PendingUpdate` 返回 `up_to_date` 或 `available`。
  - `download_and_install_update(InstallUpdateInput { expected_version })`：先检查便携模式（拦截返回 `UPDATER_PORTABLE_UNSUPPORTED`）、公钥配置（`UPDATER_NOT_CONFIGURED`）、并发锁（`UPDATER_BUSY`）及待安装版本一致性；下载回调持续检测取消标志并推送 `"updater://progress"`（`downloading` → `verifying` → `installing` → `completed` / `cancelled` / `failed`）；区分 minisign 验签失败（`UPDATER_SIGNATURE_INVALID`）与网络/下载错误（`UPDATER_CHECK_FAILED` / `UPDATER_DOWNLOAD_FAILED`）。
  - `cancel_update_download`：置位取消标志，促使下载回调尽快安全中止并返回 `status = "cancelled"`。
- **代理协议校验与凭据全程脱敏**：
  - 校验 `GlobalConfig.proxy_url` 仅允许 `http`、`https`、`socks5`、`socks5h` 四种 scheme 且必须含非空 host（非法配置返回明确脱敏错误而不盲目透传）。
  - 提供 `redact_proxy_url` 剥离 URL 中的 `username:password@` 凭据段，仅保留 `scheme://host[:port]` 用于 `UpdaterStatusDto.proxy_display`；同时对来自底层网络/插件的错误文本做凭据脱敏，确保日志与 IPC 错误永不回显代理账号密码。
- **便携模式探测（`is_portable_mode` / `is_portable_mode_in_dir`）**：
  - 检测当前可执行文件所在目录是否存在 `.memotrace-portable` 标记文件；通过 `fs::symlink_metadata` 严格要求为常规文件且 `!is_symlink()`（拒绝符号链接伪造）。
  - 便携模式下 `portable_mode = true`、`can_auto_install = false`：允许用户执行只读版本检查了解新版本，但任何安装调用均返回 `UPDATER_PORTABLE_UNSUPPORTED`。

### 2. 前端类型契约、UI 与静默检查（`src/lib/tauri.ts`、`UpdaterSection.tsx`、`App.tsx`）

- **精准 DTO 与 IPC 封装（`src/lib/tauri.ts`）**：
  - 定义 `UpdaterStatusDto`、`CheckUpdateInput`、`UpdateCheckResultDto`、`InstallUpdateInput`、`UpdateInstallResultDto`、`UpdateProgressDto` 与 4 个命令封装及 `listenUpdateProgress`（订阅 `"updater://progress"`）。
  - 在非 Tauri 浏览器预览模式返回本地只读 mock 状态，严禁发起真实 `fetch` 或外部请求。
- **设置页更新组件（`src/components/settings/UpdaterSection.tsx` & `src/App.tsx`）**：
  - 呈现当前版本号、minisign 公钥就绪状态（未配置正式公钥时给出平和说明而非报错弹窗）、代理脱敏摘要 `proxy_display` 及便携模式提醒。
  - 展示可用版本与更新说明时统一使用 React 文本节点纯文本渲染，**严禁 `dangerouslySetInnerHTML`** 防 XSS。
  - `can_auto_install` 为真时提供“下载并安装”、“取消下载”与实时进度条（字节数与百分比）；安装完成后提示重启生效；便携模式隐藏自动覆写操作并引导手动覆盖升级。
  - `App.tsx` 首次加载 `GlobalConfig` 后，仅当 `isTauriRuntime() && config.update_check_enabled === true` 时触发一次非阻塞 `checkForUpdates({ manual: false })`。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 更新网络依赖归属 | **仅在 `src-tauri/Cargo.toml` 接入 `tauri-plugin-updater = "2"`** | **放入 `crates/core-*`**：直接违反红线 1（核心层绝对零网络依赖），会被 `audit_redlines.py` 阻断 |
| 缺少正式公钥时的行为 | **保持应用正常启动，降级为 `not_configured` / `UPDATER_NOT_CONFIGURED`，绝不跳过验签** | **启动 panic 或降级为无验签 HTTP 更新**：前者破坏源码本地开发体验，后者引入中间人篡改执行风险 |
| 便携模式下的更新策略 | **允许只读检查更新，拦截自动安装（`UPDATER_PORTABLE_UNSUPPORTED`）** | **在便携版执行 NSIS 安装或强行自替换**：会破坏免安装目录的便携语义、写权限边界与用户独立配置 |
| 发布说明渲染方式 | **纯文本节点渲染（严禁 `dangerouslySetInnerHTML`）** | **直接渲染远端 HTML/Markdown 为原始 HTML**：远端元数据属于不可信输入，存在桌面 WebView 脚本注入风险 |

## 风险与权衡

- **[风险] 上游 `tauri-plugin-updater` 底层在未配置 `plugins.updater` 时可能因直接调用默认 `app.updater()` 报错** → **缓解**：注册插件使用 `tauri_plugin_updater::Builder::new().build()`，实际检查/安装全部先经 `UpdaterState` 前置解析校验公钥与端点后再显式使用 `app.updater_builder()` 构造，未配置时零异常降级。
- **[风险] 代理 URL 带账号密码时，底层网络错误字符串可能回显原始 URL** → **缓解**：在代理校验、状态 DTO 与错误转换出口统一执行凭据剥离脱敏（`redact_proxy_url` 及错误文本清洗），并由离线单测断言凭据明文不出现在任何返回值或错误消息中。
- **[风险] 离线开发环境无真实签名 GitHub Release 资产，无法完成端到端网络下载与安装覆写实测** → **缓解**：在 `src-tauri/src/updater.rs` 全面覆盖开关关闭零网络、公钥格式校验、代理校验与脱敏、并发锁与取消标志、便携模式拦截等离线单测；将真实签名 Release 端到端下载、minisign 验签与安装实测独立留痕于 `tasks.md` 末节 `[ ]`。
