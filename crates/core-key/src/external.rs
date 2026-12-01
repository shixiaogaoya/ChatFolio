//! 外部 `providers/*/provider.json` 发现与 `stdin`/`stdout` JSON CLI 协议执行器。
//!
//! 严禁通过命令行参数传递密钥或敏感路径字段，且必须在用户显式确认后才可拉起外部子进程。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use chatfolio_core_crypto::{
    KeyHex, KeyMode, KeySet, OfflineEmoticonKey, OfflineV2MediaKey, normalize_rel_path,
};
use serde::Deserialize;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::KeyError;
use crate::model::{KeyProvider, KeyRequest, ProviderManifest};
use crate::verify::verify_keyset_against_db_storage;
use crate::win32_ffi::ProcessTreeJob;

const MAX_EXTERNAL_STDOUT_BYTES: usize = 1024 * 1024;

/// 外部扩展清单发现来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSource {
    /// 顶层工作目录 `<workspace_dir>/providers/*/provider.json`。
    Workspace,
    /// 应用安装目录 `<install_dir>/providers/*/provider.json`。
    InstallDir,
}

/// 已发现并完成清单校验的外部 `KeyProvider`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredProvider {
    /// 清单元数据。
    pub manifest: ProviderManifest,
    /// `provider.json` 文件绝对/规范路径。
    pub manifest_path: PathBuf,
    /// 该扩展所在目录（用于解析相对可执行文件并作为子进程工作目录）。
    pub provider_dir: PathBuf,
    /// 校验后的可执行文件路径。
    pub executable_path: PathBuf,
    /// 发现来源。
    pub source: ProviderSource,
}

/// 扫描顶层工作目录与可选安装目录下的 `providers/*/provider.json` 清单。
///
/// 当工作目录与安装目录存在相同 `id` 时，优先保留工作目录中的扩展定义。
pub fn discover_providers(
    workspace_dir: Option<&Path>,
    install_dir: Option<&Path>,
) -> Result<Vec<DiscoveredProvider>, KeyError> {
    let mut providers = Vec::new();
    let mut seen_ids = BTreeSet::new();

    if let Some(ws) = workspace_dir {
        scan_providers_root(&ws.join("providers"), ProviderSource::Workspace, &mut seen_ids, &mut providers)?;
    }
    if let Some(install) = install_dir {
        scan_providers_root(&install.join("providers"), ProviderSource::InstallDir, &mut seen_ids, &mut providers)?;
    }

    providers.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    Ok(providers)
}

fn scan_providers_root(
    providers_root: &Path,
    source: ProviderSource,
    seen_ids: &mut BTreeSet<String>,
    out: &mut Vec<DiscoveredProvider>,
) -> Result<(), KeyError> {
    if !providers_root.exists() || !providers_root.is_dir() {
        return Ok(());
    }

    let entries = fs::read_dir(providers_root).map_err(|err| {
        KeyError::io(
            format!("扫描外部 providers 目录失败: {}", providers_root.display()),
            &err,
        )
    })?;

    let mut subdirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            KeyError::io(
                format!("读取 providers 目录项失败: {}", providers_root.display()),
                &err,
            )
        })?;
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
        }
    }
    subdirs.sort();

    for provider_dir in subdirs {
        let manifest_path = provider_dir.join("provider.json");
        if !manifest_path.is_file() {
            continue;
        }
        let discovered = load_provider_manifest(&manifest_path, &provider_dir, source)?;
        if seen_ids.insert(discovered.manifest.id.clone()) {
            out.push(discovered);
        }
    }
    Ok(())
}

/// 读取并校验单个 `provider.json` 清单。
pub fn load_provider_manifest(
    manifest_path: &Path,
    provider_dir: &Path,
    source: ProviderSource,
) -> Result<DiscoveredProvider, KeyError> {
    let text = fs::read_to_string(manifest_path).map_err(|err| {
        KeyError::io(
            format!("读取 provider.json 失败: {}", manifest_path.display()),
            &err,
        )
    })?;
    let manifest: ProviderManifest = serde_json::from_str(&text).map_err(|err| KeyError::Json {
        context: format!("解析 {} 失败", manifest_path.display()),
        detail: err.to_string(),
    })?;

    validate_manifest(&manifest)?;
    let executable_path = resolve_safe_executable(provider_dir, &manifest)?;

    Ok(DiscoveredProvider {
        manifest,
        manifest_path: manifest_path.to_path_buf(),
        provider_dir: provider_dir.to_path_buf(),
        executable_path,
        source,
    })
}

fn validate_manifest(manifest: &ProviderManifest) -> Result<(), KeyError> {
    if manifest.schema_version == 0 {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "schema_version 必须 >= 1".to_owned(),
        });
    }
    let id = manifest.id.trim();
    if id.is_empty()
        || id != manifest.id
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "provider id 仅允许 ASCII 字母、数字、'-' 与 '_'".to_owned(),
        });
    }
    if manifest.executable.trim().is_empty() {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "executable 不能为空".to_owned(),
        });
    }
    if manifest.timeout_sec == 0 {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "timeout_sec 必须 >= 1".to_owned(),
        });
    }
    Ok(())
}

fn resolve_safe_executable(
    provider_dir: &Path,
    manifest: &ProviderManifest,
) -> Result<PathBuf, KeyError> {
    let exe_rel = Path::new(manifest.executable.trim());
    if exe_rel.is_absolute()
        || exe_rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "executable 必须为 provider 目录内的相对路径且禁止根路径/盘符/'..' 越界".to_owned(),
        });
    }
    let joined = provider_dir.join(exe_rel);
    if joined.exists()
        && let (Ok(canon_dir), Ok(canon_exe)) = (fs::canonicalize(provider_dir), fs::canonicalize(&joined))
        && !canon_exe.starts_with(&canon_dir)
    {
        return Err(KeyError::ProviderProtocolViolation {
            provider_id: manifest.id.clone(),
            detail: "executable 规范化路径越界出 provider 目录（拒绝符号链接逃逸）".to_owned(),
        });
    }
    Ok(joined)
}

/// 外部 `providers/` CLI 扩展调用器。
///
/// 默认 `user_confirmed = false`，必须显式调用 `with_user_confirmation(true)` 后才允许拉起子进程。
#[derive(Debug, Clone)]
pub struct ExternalKeyProvider {
    provider: DiscoveredProvider,
    user_confirmed: bool,
    timeout_override: Option<Duration>,
}

impl ExternalKeyProvider {
    /// 构造外部提供器（默认未确认，调用前需先由用户确认）。
    #[must_use]
    pub const fn new(provider: DiscoveredProvider) -> Self {
        Self {
            provider,
            user_confirmed: false,
            timeout_override: None,
        }
    }

    /// 设置用户显式确认状态。
    #[must_use]
    pub const fn with_user_confirmation(mut self, confirmed: bool) -> Self {
        self.user_confirmed = confirmed;
        self
    }

    /// 可选覆盖清单超时时间（主要用于测试超短超时场景）。
    #[must_use]
    pub const fn with_timeout_override(mut self, timeout: Duration) -> Self {
        self.timeout_override = Some(timeout);
        self
    }

    /// 返回关联的扩展元数据。
    #[must_use]
    pub const fn provider(&self) -> &DiscoveredProvider {
        &self.provider
    }

    /// 构建标准外部进程 `Command`（严格零命令行参数，防止密钥或敏感路径泄漏到进程参数表）。
    pub fn build_command(&self) -> Result<Command, KeyError> {
        if !self.provider.executable_path.is_file() {
            return Err(KeyError::ProviderNotFound {
                provider_id: self.provider.manifest.id.clone(),
            });
        }

        let mut cmd = Command::new(&self.provider.executable_path);
        cmd.current_dir(&self.provider.provider_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // 防御性自检：确保命令行参数列表严格为空。
        if cmd.get_args().next().is_some() {
            return Err(KeyError::ProviderProtocolViolation {
                provider_id: self.provider.manifest.id.clone(),
                detail: "禁止通过命令行参数向外部 KeyProvider 传递任何字段".to_owned(),
            });
        }
        Ok(cmd)
    }

    fn effective_timeout(&self) -> Duration {
        self.timeout_override
            .unwrap_or_else(|| Duration::from_secs(self.provider.manifest.timeout_sec.max(1)))
    }
}

impl KeyProvider for ExternalKeyProvider {
    fn provider_id(&self) -> &str {
        &self.provider.manifest.id
    }

    fn acquire_verified_keyset(&self, request: &KeyRequest) -> Result<KeySet, KeyError> {
        let provider_id = self.provider.manifest.id.as_str();
        if !self.user_confirmed {
            return Err(KeyError::ConfirmationRequired {
                provider_id: provider_id.to_owned(),
            });
        }

        let request_json = Zeroizing::new(serde_json::to_string(request).map_err(|err| KeyError::Json {
            context: "序列化 KeyRequest 失败".to_owned(),
            detail: err.to_string(),
        })?);

        let timeout = self.effective_timeout();
        let deadline = Instant::now() + timeout;

        let mut cmd = self.build_command()?;
        let mut child = cmd.spawn().map_err(|err| KeyError::ProviderSpawnFailed {
            provider_id: provider_id.to_owned(),
            detail: err.to_string(),
        })?;
        let job = ProcessTreeJob::try_attach(&child);

        let stdout_raw = run_child_with_deadline(
            provider_id,
            &mut child,
            job.as_ref(),
            request_json,
            timeout,
            deadline,
        )?;
        let key_set = parse_external_stdout_keyset(provider_id, &stdout_raw)?;

        let db_storage_dir = request.effective_db_storage_dir();
        verify_keyset_against_db_storage(
            &key_set,
            db_storage_dir,
            request.preferred_sample_db(),
            &request.target_dbs,
        )?;
        Ok(key_set)
    }
}

fn terminate_process_tree(child: &mut Child, job: Option<&ProcessTreeJob>) {
    if let Some(j) = job {
        j.terminate();
    }
    let _ = child.kill();
    let _ = child.wait();
}

struct ChildIoReceivers {
    stdin_rx: mpsc::Receiver<Result<(), String>>,
    stdout_rx: mpsc::Receiver<Result<Zeroizing<Vec<u8>>, String>>,
}

fn spawn_child_io_workers(child: &mut Child, request_json: Zeroizing<String>) -> ChildIoReceivers {
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    thread::spawn(move || {
        let res = match stdin_pipe {
            Some(mut pipe) => pipe
                .write_all(request_json.as_bytes())
                .and_then(|()| pipe.write_all(b"\n"))
                .and_then(|()| pipe.flush())
                .map_err(|err| err.to_string()),
            None => Ok(()),
        };
        let _ = stdin_tx.send(res);
    });

    let (stdout_tx, stdout_rx) = mpsc::sync_channel::<Result<Zeroizing<Vec<u8>>, String>>(1);
    thread::spawn(move || {
        let mut buf = Zeroizing::new(Vec::new());
        let res = match stdout_pipe {
            Some(pipe) => {
                let cap = u64::try_from(MAX_EXTERNAL_STDOUT_BYTES + 1)
                    .unwrap_or(1024 * 1024 + 1);
                match pipe.take(cap).read_to_end(&mut buf) {
                    Ok(_) => Ok(buf),
                    Err(err) => Err(err.to_string()),
                }
            }
            None => Ok(buf),
        };
        let _ = stdout_tx.send(res);
    });

    // 排空 stderr 管道防止子进程因缓冲区写满阻塞，同时严禁保留或转发任何原始字节内容。
    thread::spawn(move || {
        if let Some(mut pipe) = stderr_pipe {
            let mut scratch = [0_u8; 1024];
            while let Ok(n) = pipe.read(&mut scratch) {
                if n == 0 {
                    break;
                }
            }
            scratch.zeroize();
        }
    });

    ChildIoReceivers {
        stdin_rx,
        stdout_rx,
    }
}

fn wait_child_exit_before_deadline(
    provider_id: &str,
    child: &mut Child,
    job: Option<&ProcessTreeJob>,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<(), KeyError> {
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_process_tree(child, job);
                    return Err(KeyError::ProviderTimeout {
                        provider_id: provider_id.to_owned(),
                        timeout_ms,
                    });
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                terminate_process_tree(child, job);
                return Err(KeyError::ProviderSpawnFailed {
                    provider_id: provider_id.to_owned(),
                    detail: format!("等待子进程状态失败: {err}"),
                });
            }
        }
    };

    if !status.success() {
        terminate_process_tree(child, job);
        return Err(KeyError::ProviderNonZeroExit {
            provider_id: provider_id.to_owned(),
            exit_code: status.code(),
        });
    }
    Ok(())
}

fn run_child_with_deadline(
    provider_id: &str,
    child: &mut Child,
    job: Option<&ProcessTreeJob>,
    request_json: Zeroizing<String>,
    timeout: Duration,
    deadline: Instant,
) -> Result<Zeroizing<String>, KeyError> {
    let io = spawn_child_io_workers(child, request_json);
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    wait_child_exit_before_deadline(provider_id, child, job, timeout_ms, deadline)?;

    // 子进程已确认退出 0 时，给予读取线程短暂排空宽限，避免临近 deadline 退出时管道尚未收尾误报超时。
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(250));
    let stdout_bytes = match io.stdout_rx.recv_timeout(remaining) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => {
            terminate_process_tree(child, job);
            return Err(KeyError::ProviderSpawnFailed {
                provider_id: provider_id.to_owned(),
                detail: format!("读取外部 KeyProvider 标准输出失败: {err}"),
            });
        }
        Err(RecvTimeoutError::Timeout) => {
            terminate_process_tree(child, job);
            return Err(KeyError::ProviderTimeout {
                provider_id: provider_id.to_owned(),
                timeout_ms,
            });
        }
        Err(RecvTimeoutError::Disconnected) => {
            terminate_process_tree(child, job);
            return Err(KeyError::ProviderRejected {
                provider_id: provider_id.to_owned(),
                error_code: Some("STDOUT_CHANNEL_CLOSED".to_owned()),
                message: "外部 KeyProvider 标准输出读取通道异常关闭".to_owned(),
            });
        }
    };

    if stdout_bytes.len() > MAX_EXTERNAL_STDOUT_BYTES {
        return Err(KeyError::ProviderRejected {
            provider_id: provider_id.to_owned(),
            error_code: Some("STDOUT_TOO_LARGE".to_owned()),
            message: format!("外部 KeyProvider 标准输出超过 {MAX_EXTERNAL_STDOUT_BYTES} 字节限制"),
        });
    }

    if stdout_bytes.is_empty()
        && let Ok(Err(stdin_err)) = io.stdin_rx.try_recv()
    {
        return Err(KeyError::ProviderSpawnFailed {
            provider_id: provider_id.to_owned(),
            detail: format!("写入标准输入失败: {stdin_err}"),
        });
    }

    let stdout_str = Zeroizing::new(String::from_utf8(stdout_bytes.to_vec()).map_err(|_| {
        KeyError::ProviderRejected {
            provider_id: provider_id.to_owned(),
            error_code: Some("INVALID_UTF8".to_owned()),
            message: "外部 KeyProvider 标准输出不是合法 UTF-8".to_owned(),
        }
    })?);

    Ok(stdout_str)
}

#[derive(Deserialize)]
struct ExternalResponseRaw {
    ok: bool,
    #[serde(default)]
    key_hex: Option<String>,
    #[serde(default)]
    master_key: Option<String>,
    #[serde(default)]
    key_mode: KeyMode,
    #[serde(default)]
    master_key_mode: Option<KeyMode>,
    #[serde(default)]
    db_keys: BTreeMap<String, String>,
    #[serde(default)]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(default)]
    v2_media_key: Option<ExternalV2MediaRaw>,
    #[serde(default)]
    emoticon_key: Option<ExternalEmoticonKeyRaw>,
    #[serde(default)]
    key_set: Option<ExternalKeySetRaw>,
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    message: String,
}

impl Drop for ExternalResponseRaw {
    fn drop(&mut self) {
        if let Some(ref mut k) = self.key_hex {
            k.zeroize();
        }
        if let Some(ref mut mk) = self.master_key {
            mk.zeroize();
        }
        for val in self.db_keys.values_mut() {
            val.zeroize();
        }
        if let Some(ref mut v2) = self.v2_media_key {
            v2.zeroize();
        }
        if let Some(ref mut em) = self.emoticon_key {
            em.zeroize();
        }
        if let Some(ref mut ks) = self.key_set {
            ks.zeroize();
        }
        if let Some(ref mut ec) = self.error_code {
            ec.zeroize();
        }
        self.message.zeroize();
    }
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct ExternalV2MediaRaw {
    aes_key_hex: String,
    xor_key: u8,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExternalEmoticonKeyRaw {
    Hex(String),
    Object { aes_key_hex: String },
}

impl ExternalEmoticonKeyRaw {
    fn aes_key_hex(&self) -> &str {
        match self {
            Self::Hex(hex) => hex,
            Self::Object { aes_key_hex } => aes_key_hex,
        }
    }
}

impl Zeroize for ExternalEmoticonKeyRaw {
    fn zeroize(&mut self) {
        match self {
            Self::Hex(hex) => hex.zeroize(),
            Self::Object { aes_key_hex } => aes_key_hex.zeroize(),
        }
    }
}

impl Drop for ExternalEmoticonKeyRaw {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[derive(Deserialize)]
struct ExternalKeySetRaw {
    #[serde(default)]
    master_key: Option<String>,
    #[serde(default)]
    key_hex: Option<String>,
    #[serde(default)]
    key_mode: KeyMode,
    #[serde(default)]
    master_key_mode: Option<KeyMode>,
    #[serde(default)]
    db_keys: BTreeMap<String, String>,
    #[serde(default)]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(default)]
    v2_media_key: Option<ExternalV2MediaRaw>,
    #[serde(default)]
    emoticon_key: Option<ExternalEmoticonKeyRaw>,
}

impl Zeroize for ExternalKeySetRaw {
    fn zeroize(&mut self) {
        if let Some(ref mut mk) = self.master_key {
            mk.zeroize();
        }
        if let Some(ref mut kh) = self.key_hex {
            kh.zeroize();
        }
        for val in self.db_keys.values_mut() {
            val.zeroize();
        }
        if let Some(ref mut v2) = self.v2_media_key {
            v2.zeroize();
        }
        if let Some(ref mut em) = self.emoticon_key {
            em.zeroize();
        }
    }
}

impl Drop for ExternalKeySetRaw {
    fn drop(&mut self) {
        self.zeroize();
    }
}

fn parse_external_stdout_keyset(
    provider_id: &str,
    stdout_raw: &str,
) -> Result<KeySet, KeyError> {
    let lines: Vec<&str> = stdout_raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() != 1 {
        return Err(KeyError::ProviderRejected {
            provider_id: provider_id.to_owned(),
            error_code: Some("INVALID_STDOUT_FRAMING".to_owned()),
            message: format!("外部 KeyProvider 必须在 stdout 输出单行 JSON，实际非空行数：{}", lines.len()),
        });
    }

    let raw: ExternalResponseRaw = serde_json::from_str(lines[0]).map_err(|_| KeyError::ProviderRejected {
        provider_id: provider_id.to_owned(),
        error_code: Some("INVALID_JSON".to_owned()),
        message: "外部 KeyProvider 输出的 JSON 格式非法".to_owned(),
    })?;

    if !raw.ok {
        return Err(KeyError::ProviderRejected {
            provider_id: provider_id.to_owned(),
            error_code: Some("PROVIDER_REPORTED_FAILURE".to_owned()),
            message: "外部 KeyProvider 返回失败响应（详细输出已脱敏省略）".to_owned(),
        });
    }

    let default_mode = raw
        .key_set
        .as_ref()
        .map_or(raw.key_mode, |ks| {
            if ks.key_mode.is_auto() {
                raw.key_mode
            } else {
                ks.key_mode
            }
        });
    let master_mode = raw
        .key_set
        .as_ref()
        .and_then(|ks| ks.master_key_mode)
        .or(raw.master_key_mode)
        .unwrap_or(default_mode);

    let master_hex = raw
        .key_set
        .as_ref()
        .and_then(|ks| ks.master_key.as_deref().or(ks.key_hex.as_deref()))
        .or(raw.master_key.as_deref())
        .or(raw.key_hex.as_deref());

    let master_key = match master_hex.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hex) => Some(
            KeyHex::from_hex_with_mode(hex, master_mode).map_err(|_| KeyError::InvalidKeyFormat {
                detail: "外部 KeyProvider 返回的主密钥格式非法".to_owned(),
            })?,
        ),
        None => None,
    };

    let db_keys = collect_external_db_keys(&raw, default_mode)?;

    let raw_v2 = raw
        .key_set
        .as_ref()
        .and_then(|ks| ks.v2_media_key.as_ref())
        .or(raw.v2_media_key.as_ref());
    let v2_media_key = match raw_v2 {
        Some(v2) => Some(
            OfflineV2MediaKey::from_aes_hex_and_xor(&v2.aes_key_hex, v2.xor_key).map_err(|_| {
                KeyError::InvalidKeyFormat {
                    detail: "外部 KeyProvider 返回的 v2_media_key 格式非法".to_owned(),
                }
            })?,
        ),
        None => None,
    };

    let raw_emoticon = raw
        .key_set
        .as_ref()
        .and_then(|ks| ks.emoticon_key.as_ref())
        .or(raw.emoticon_key.as_ref());
    let emoticon_key = match raw_emoticon
        .map(|em| em.aes_key_hex().trim())
        .filter(|s| !s.is_empty())
    {
        Some(hex) => Some(
            OfflineEmoticonKey::from_aes_hex(hex).map_err(|_| KeyError::InvalidKeyFormat {
                detail: "外部 KeyProvider 返回的 emoticon_key 格式非法".to_owned(),
            })?,
        ),
        None => None,
    };

    if master_key.is_none() && db_keys.is_empty() {
        return Err(KeyError::MissingKey {
            detail: format!("外部 KeyProvider ({provider_id}) 未返回任何 master_key 或 db_keys"),
        });
    }

    Ok(KeySet {
        master_key,
        db_keys,
        v2_media_key,
        emoticon_key,
    })
}

fn collect_external_db_keys(
    raw: &ExternalResponseRaw,
    default_mode: KeyMode,
) -> Result<BTreeMap<String, KeyHex>, KeyError> {
    let mut normalized_modes = BTreeMap::new();
    for (rel, mode) in &raw.db_key_modes {
        let norm = normalize_rel_path(rel);
        if !norm.is_empty() {
            normalized_modes.insert(norm, *mode);
        }
    }
    if let Some(ks) = raw.key_set.as_ref() {
        for (rel, mode) in &ks.db_key_modes {
            let norm = normalize_rel_path(rel);
            if !norm.is_empty() {
                normalized_modes.insert(norm, *mode);
            }
        }
    }

    let mut db_keys = BTreeMap::new();
    let raw_db_keys = raw
        .key_set
        .as_ref()
        .filter(|ks| !ks.db_keys.is_empty())
        .map_or(&raw.db_keys, |ks| &ks.db_keys);

    for (rel_path, hex) in raw_db_keys {
        let norm = normalize_rel_path(rel_path);
        if norm.is_empty() {
            return Err(KeyError::InvalidKeyFormat {
                detail: "外部 KeyProvider 返回的 db_keys 存在空路径".to_owned(),
            });
        }
        let mode = normalized_modes
            .get(&norm)
            .copied()
            .unwrap_or(default_mode);
        let parsed = KeyHex::from_hex_with_mode(hex, mode).map_err(|_| KeyError::InvalidKeyFormat {
            detail: format!("外部 KeyProvider 返回的按库密钥 {norm} 格式非法"),
        })?;
        db_keys.insert(norm, parsed);
    }
    Ok(db_keys)
}
