# Spec: 桌面端签名检查更新、代理脱敏与便携模式保护（updater）

## ADDED Requirements

### Requirement: 宿主独占更新依赖与核心层零网络隔离
自动更新能力必须（MUST）仅在 `src-tauri` 桌面宿主通过 `tauri-plugin-updater` 集成，`crates/core-*` 必须（MUST）保持绝对零网络依赖；基础 `src-tauri/tauri.conf.json` 必须（MUST）保持不开启 `createUpdaterArtifacts`，且严禁将任何签名私钥提交进仓库。

#### Scenario: 接入更新插件后核心层仍通过零网络红线审计
- **WHEN** 在 `src-tauri` 注册 `tauri-plugin-updater` 并运行 `python -B scripts/ci/audit_redlines.py` 与 `cargo test -p memotrace-app`
- **THEN** 全部 `crates/core-*` 正常依赖树与源码均保持零网络依赖并通过红线审计，基础 `tauri.conf.json` 不含 `createUpdaterArtifacts` 且未配置更新私钥时可正常编译测试

### Requirement: Minisign 强制验签与未配置安全降级
桌面宿主必须（MUST）强制要求有效的 minisign 公钥与更新端点方可发起更新检查或安装，严禁跳过签名校验；当未配置正式公钥或检测到占位符/非法格式时，应用必须（MUST）正常启动并安全降级（`configured = false`，手动检查返回 `status = "not_configured"`，安装返回 `UPDATER_NOT_CONFIGURED`），验签失败必须（MUST）返回 `UPDATER_SIGNATURE_INVALID`。

#### Scenario: 缺少正式公钥或占位符时安全降级而不崩溃
- **WHEN** 在未配置 `plugins.updater` 或公钥为空/占位符/非法 base64 的环境中启动应用，并依次调用 `get_updater_status`、`check_for_updates({ manual: true })` 与 `download_and_install_update`
- **THEN** 应用正常启动，`get_updater_status` 返回 `configured: false` 与 `pubkey_source: "none"`，`check_for_updates` 返回 `status: "not_configured"`，`download_and_install_update` 返回 `UPDATER_NOT_CONFIGURED` 错误且绝不跳过验签

### Requirement: 默认关闭静默零请求与并发防重入取消
`GlobalConfig.update_check_enabled` 默认关闭时，静默检查（`manual: false`）必须（MUST）在触网前直接返回 `status = "disabled"` 做到零网络请求；仅允许用户显式触发手动检查（`manual: true`）或在开关开启时于启动后静默检查一次；宿主必须（MUST）维护并发互斥锁（冲突返回 `UPDATER_BUSY`）、取消标志（`cancel_update_download`）并通过 `"updater://progress"` 推送结构化阶段进度。

#### Scenario: 更新开关关闭时静默检查零网络且并发请求被互斥拦截
- **WHEN** `update_check_enabled` 为 `false` 时调用 `check_for_updates({ manual: false })`，或在更新任务执行期间再次发起检查/安装及触发 `cancel_update_download`
- **THEN** 关闭状态下的静默检查零网络返回 `status = "disabled"`；并发重入被拒绝并返回 `UPDATER_BUSY`；取消信号置位后下载流程安全中止并返回 `status = "cancelled"`

### Requirement: 代理协议校验与凭据全程脱敏
桌面宿主在构造更新请求时必须（MUST）复用代理校验规则，仅放行含合法 host 的 `http`、`https`、`socks5`、`socks5h` 代理 URL 并透传至 `updater_builder().proxy(...)`；向前端返回的 `proxy_display` 与所有更新错误消息必须（MUST）剥离 `username:password@` 凭据段，严禁明文回显代理账号或密码。

#### Scenario: 合法带凭据代理脱敏展示且非法协议被拦截
- **WHEN** 配置形如 `http://user:secret@127.0.0.1:7897` 的代理或非法协议（如 `file://`、`ftp://`、缺少 host）的 `proxy_url`
- **THEN** 合法代理经 `redact_proxy_url` 在 `UpdaterStatusDto.proxy_display` 与错误消息中剥离 `user:secret@` 后再返回；非法协议或缺少 host 的配置被明确拒绝且不泄露凭据

### Requirement: 便携模式安装保护与前端安全呈现
桌面宿主必须（MUST）通过 `fs::symlink_metadata` 检测可执行文件同目录是否存在非符号链接的常规文件 `.memotrace-portable`；便携模式下必须（MUST）设置 `portable_mode = true` 与 `can_auto_install = false`，允许只读检查更新但拦截 `download_and_install_update` 并返回 `UPDATER_PORTABLE_UNSUPPORTED`；前端设置页必须（MUST）以纯文本安全展示更新说明（严禁 `dangerouslySetInnerHTML`）并在非桌面浏览器模式保持零外连本地演示。

#### Scenario: 便携模式拦截自动安装且前端纯文本安全展示状态
- **WHEN** 可执行同目录存在常规 `.memotrace-portable` 文件（或符号链接伪造文件）时查询状态与触发安装，并在前端 `UpdaterSection` 渲染包含 HTML 标签文本的更新说明或处于非桌面浏览器预览环境
- **THEN** 常规标记文件触发便携模式拦截安装返回 `UPDATER_PORTABLE_UNSUPPORTED`（符号链接不视为有效标记）；前端以纯文本安全展示更新说明与便携提示，浏览器演示模式零外连运行
