//! 生效 `ffmpeg` 可执行文件解析（自定义本机路径 > 内置 LGPL sidecar > 系统 PATH > 降级无 `ffmpeg`）。

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config;

/// 相对于宿主可执行文件目录的内置 LGPL `ffmpeg` sidecar 候选路径（按优先级排序）。
const SIDECAR_CANDIDATES: &[&[&str]] = &[
    &["ffmpeg.exe"],
    &["ffmpeg-x86_64-pc-windows-msvc.exe"],
    &["binaries", "ffmpeg-x86_64-pc-windows-msvc.exe"],
];

#[cfg(windows)]
const SYSTEM_PATH_FFMPEG_NAME: &str = "ffmpeg.exe";
#[cfg(not(windows))]
const SYSTEM_PATH_FFMPEG_NAME: &str = "ffmpeg";

/// 当前生效的 `ffmpeg` 来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FfmpegSource {
    Custom,
    Sidecar,
    SystemPath,
    None,
}

/// 解析后的生效 `ffmpeg` 路径及其来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveFfmpeg {
    pub path: Option<PathBuf>,
    pub source: FfmpegSource,
}

impl EffectiveFfmpeg {
    /// 返回是否解析到可用的 `ffmpeg` 可执行文件。
    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.path.is_some() && !matches!(self.source, FfmpegSource::None)
    }
}

/// 返回当前宿主可执行文件所在目录（用于探测同目录或 `binaries/` 下的内置 sidecar）。
#[must_use]
pub(crate) fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

/// 依据全局配置的 `configured_path`、宿主可执行文件目录及系统 `PATH` 解析生效 `ffmpeg`。
///
/// 优先级：`Custom`（用户显式配置且通过合法性与常规文件校验）> `Sidecar`（宿主同级或
/// `binaries/` 下的内置 LGPL sidecar）> `SystemPath`（系统 `PATH` 绝对路径目录中的合规 `ffmpeg`）> `None`（诚实降级 `FallbackThumbnail`）。
#[must_use]
pub fn resolve_effective_ffmpeg(configured_path: Option<&str>) -> EffectiveFfmpeg {
    let exe_dir = current_exe_dir();
    let path_env = std::env::var_os("PATH");
    resolve_effective_ffmpeg_with_sources(configured_path, exe_dir.as_deref(), path_env.as_deref())
}

/// 使用显式 `exe_dir` 解析生效 `ffmpeg`（隔离真实宿主目录与系统 `PATH`，便于离线单元测试）。
#[must_use]
pub fn resolve_effective_ffmpeg_with_exe_dir(
    configured_path: Option<&str>,
    exe_dir: Option<&Path>,
) -> EffectiveFfmpeg {
    resolve_effective_ffmpeg_with_sources(configured_path, exe_dir, None)
}

/// 使用显式 `exe_dir` 与 `path_env` 解析生效 `ffmpeg`（完全隔离宿主环境变量，便于离线单元测试）。
#[must_use]
pub fn resolve_effective_ffmpeg_with_sources(
    configured_path: Option<&str>,
    exe_dir: Option<&Path>,
    path_env: Option<&OsStr>,
) -> EffectiveFfmpeg {
    if let Some(custom_path) = configured_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(resolve_custom_ffmpeg)
    {
        return EffectiveFfmpeg {
            path: Some(custom_path),
            source: FfmpegSource::Custom,
        };
    }

    if let Some(dir) = exe_dir
        && let Some(sidecar_path) = probe_sidecar_in_exe_dir(dir)
    {
        return EffectiveFfmpeg {
            path: Some(sidecar_path),
            source: FfmpegSource::Sidecar,
        };
    }

    if let Some(raw_path) = path_env
        && let Some(system_path) = probe_ffmpeg_in_system_path(raw_path)
    {
        return EffectiveFfmpeg {
            path: Some(system_path),
            source: FfmpegSource::SystemPath,
        };
    }

    EffectiveFfmpeg {
        path: None,
        source: FfmpegSource::None,
    }
}

fn resolve_custom_ffmpeg(trimmed: &str) -> Option<PathBuf> {
    let normalized = config::validate_and_normalize_ffmpeg_path(trimmed).ok()?;
    let meta = fs::symlink_metadata(&normalized).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let canonical = fs::canonicalize(&normalized).ok()?;
    config::ensure_not_wechat_source_path_labeled(&canonical, "本机 ffmpeg_path").ok()?;
    Some(normalized)
}

fn probe_candidate_file(candidate: &Path, label: &str) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(candidate).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }

    let normalized = config::validate_path_outside_wechat_source(candidate, label).ok()?;
    let canonical = fs::canonicalize(&normalized).ok()?;
    config::ensure_not_wechat_source_path_labeled(&canonical, label).ok()?;

    Some(if normalized.is_absolute() {
        normalized
    } else {
        canonical
    })
}

fn probe_sidecar_in_exe_dir(exe_dir: &Path) -> Option<PathBuf> {
    if exe_dir.as_os_str().is_empty() {
        return None;
    }

    for segments in SIDECAR_CANDIDATES {
        let mut candidate = exe_dir.to_path_buf();
        for segment in *segments {
            candidate.push(segment);
        }

        if let Some(resolved) = probe_candidate_file(&candidate, "内置 ffmpeg sidecar") {
            return Some(resolved);
        }
    }

    None
}

fn probe_ffmpeg_in_system_path(path_env: &OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(SYSTEM_PATH_FFMPEG_NAME);
        if let Some(resolved) = probe_candidate_file(&candidate, "系统 PATH ffmpeg") {
            return Some(resolved);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(value) => value,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn write_stub_file(path: &Path) {
        if let Some(parent) = path.parent() {
            must_ok(fs::create_dir_all(parent), "创建测试父目录");
        }
        must_ok(fs::write(path, b"synthetic-ffmpeg-stub"), "写入桩文件");
    }

    #[test]
    fn custom_takes_precedence_over_sidecar_and_none() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let exe_dir = temp.path().join("app");
        let sidecar = exe_dir.join("ffmpeg.exe");
        let custom = temp.path().join("custom").join("ffmpeg.exe");
        write_stub_file(&sidecar);
        write_stub_file(&custom);

        let custom_str = format!("  {}  ", custom.display());
        let resolved = resolve_effective_ffmpeg_with_exe_dir(Some(&custom_str), Some(&exe_dir));
        assert_eq!(resolved.source, FfmpegSource::Custom);
        assert_eq!(resolved.path.as_deref(), Some(custom.as_path()));
        assert!(resolved.is_available());

        // 未配置 custom 时回退至内置 sidecar
        let fallback_sidecar = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
        assert_eq!(fallback_sidecar.source, FfmpegSource::Sidecar);
        assert_eq!(fallback_sidecar.path.as_deref(), Some(sidecar.as_path()));
        assert!(fallback_sidecar.is_available());

        // 仅空白配置也视为未配置，回退至 sidecar
        let blank_fallback = resolve_effective_ffmpeg_with_exe_dir(Some("   "), Some(&exe_dir));
        assert_eq!(blank_fallback.source, FfmpegSource::Sidecar);
        assert_eq!(blank_fallback.path.as_deref(), Some(sidecar.as_path()));

        // 既无 custom 也无 sidecar 时返回 None
        let empty_dir = temp.path().join("empty_app");
        must_ok(fs::create_dir_all(&empty_dir), "创建空宿主目录");
        let none_res = resolve_effective_ffmpeg_with_exe_dir(None, Some(&empty_dir));
        assert_eq!(none_res.source, FfmpegSource::None);
        assert_eq!(none_res.path, None);
        assert!(!none_res.is_available());

        let no_exe_dir = resolve_effective_ffmpeg_with_exe_dir(None, None);
        assert_eq!(no_exe_dir.source, FfmpegSource::None);
        assert_eq!(no_exe_dir.path, None);
    }

    #[test]
    fn sidecar_probe_follows_strict_candidate_order_and_skips_directories() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let exe_dir = temp.path().join("app");
        let c1 = exe_dir.join("ffmpeg.exe");
        let c2 = exe_dir.join("ffmpeg-x86_64-pc-windows-msvc.exe");
        let c3 = exe_dir
            .join("binaries")
            .join("ffmpeg-x86_64-pc-windows-msvc.exe");

        // 仅存在第 3 候选路径 binaries/ffmpeg-x86_64-pc-windows-msvc.exe
        write_stub_file(&c3);
        let r3 = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
        assert_eq!(r3.source, FfmpegSource::Sidecar);
        assert_eq!(r3.path.as_deref(), Some(c3.as_path()));

        // 新增第 2 候选路径，优先于第 3 候选路径
        write_stub_file(&c2);
        let r2 = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
        assert_eq!(r2.source, FfmpegSource::Sidecar);
        assert_eq!(r2.path.as_deref(), Some(c2.as_path()));

        // 将第 1 候选路径设为目录：必须跳过并继续命中第 2 候选路径
        must_ok(fs::create_dir_all(&c1), "创建同名占位目录");
        let r2_skip_dir = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
        assert_eq!(r2_skip_dir.source, FfmpegSource::Sidecar);
        assert_eq!(r2_skip_dir.path.as_deref(), Some(c2.as_path()));

        // 将第 1 候选路径替换为常规文件，优先于第 2/3 候选路径
        must_ok(fs::remove_dir(&c1), "移除占位目录");
        write_stub_file(&c1);
        let r1 = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
        assert_eq!(r1.source, FfmpegSource::Sidecar);
        assert_eq!(r1.path.as_deref(), Some(c1.as_path()));
    }

    #[test]
    fn invalid_or_missing_custom_falls_back_to_sidecar() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let exe_dir = temp.path().join("app");
        let sidecar = exe_dir.join("ffmpeg.exe");
        write_stub_file(&sidecar);

        let missing_custom = temp.path().join("missing").join("ffmpeg.exe");
        let dir_custom = temp.path().join("dir_as_custom");
        must_ok(fs::create_dir_all(&dir_custom), "创建目录型 custom");
        let wechat_custom = temp
            .path()
            .join("xwechat_files")
            .join("acct_demo")
            .join("ffmpeg.exe");
        write_stub_file(&wechat_custom);

        let invalid_inputs = [
            missing_custom.to_string_lossy().into_owned(),
            dir_custom.to_string_lossy().into_owned(),
            wechat_custom.to_string_lossy().into_owned(),
            "relative/ffmpeg.exe".to_owned(),
            "C:\\tools\\ff\0mpeg.exe".to_owned(),
        ];

        for bad in invalid_inputs {
            let resolved = resolve_effective_ffmpeg_with_exe_dir(Some(&bad), Some(&exe_dir));
            assert_eq!(
                resolved.source,
                FfmpegSource::Sidecar,
                "无效或缺失的自定义路径 `{bad}` 应回退至内置 sidecar"
            );
            assert_eq!(resolved.path.as_deref(), Some(sidecar.as_path()));
        }
    }

    #[test]
    fn rejects_fake_sidecar_inside_wechat_source_directories() {
        let temp = must_ok(TempDir::new(), "创建临时目录");

        let xwechat_exe_dir = temp.path().join("xwechat_files").join("all_users");
        write_stub_file(&xwechat_exe_dir.join("ffmpeg.exe"));
        write_stub_file(&xwechat_exe_dir.join("ffmpeg-x86_64-pc-windows-msvc.exe"));
        write_stub_file(
            &xwechat_exe_dir
                .join("binaries")
                .join("ffmpeg-x86_64-pc-windows-msvc.exe"),
        );

        let r_xwechat = resolve_effective_ffmpeg_with_exe_dir(None, Some(&xwechat_exe_dir));
        assert_eq!(r_xwechat.source, FfmpegSource::None);
        assert_eq!(r_xwechat.path, None);

        let db_storage_exe_dir = temp.path().join("acct_demo").join("DB_Storage");
        write_stub_file(&db_storage_exe_dir.join("ffmpeg.exe"));
        let r_db_storage = resolve_effective_ffmpeg_with_exe_dir(None, Some(&db_storage_exe_dir));
        assert_eq!(r_db_storage.source, FfmpegSource::None);
        assert_eq!(r_db_storage.path, None);

        // Windows 下通过无需管理员权限的目录联接（NTFS Junction）指向 xwechat_files，验证 canonicalize 拦截
        #[cfg(windows)]
        {
            let junction_exe_dir = temp.path().join("safe_app_junction");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_exe_dir.to_string_lossy(),
                    &xwechat_exe_dir.to_string_lossy(),
                ])
                .status();
            if status.is_ok_and(|s| s.success()) {
                let r_junction =
                    resolve_effective_ffmpeg_with_exe_dir(None, Some(&junction_exe_dir));
                assert_eq!(
                    r_junction.source,
                    FfmpegSource::None,
                    "经目录联接指向 xwechat_files 的伪造 sidecar 必须被拦截"
                );
                assert_eq!(r_junction.path, None);

                let custom_via_junction = junction_exe_dir.join("ffmpeg.exe");
                let r_custom_junction = resolve_effective_ffmpeg_with_exe_dir(
                    Some(&custom_via_junction.to_string_lossy()),
                    None,
                );
                assert_eq!(
                    r_custom_junction.source,
                    FfmpegSource::None,
                    "经目录联接指向 xwechat_files 的 custom ffmpeg 必须被拦截"
                );
                assert_eq!(r_custom_junction.path, None);
            }
        }
    }

    #[test]
    fn rejects_symlink_custom_and_symlink_sidecar() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let real_bin = temp.path().join("real").join("ffmpeg_real.exe");
        write_stub_file(&real_bin);

        let exe_dir = temp.path().join("app");
        let fallback_c2 = exe_dir.join("ffmpeg-x86_64-pc-windows-msvc.exe");
        write_stub_file(&fallback_c2);

        let symlink_sidecar = exe_dir.join("ffmpeg.exe");
        let symlink_custom = temp.path().join("custom_link.exe");

        #[cfg(windows)]
        let sidecar_link_ok = std::os::windows::fs::symlink_file(&real_bin, &symlink_sidecar).is_ok();
        #[cfg(unix)]
        let sidecar_link_ok = std::os::unix::fs::symlink(&real_bin, &symlink_sidecar).is_ok();

        if sidecar_link_ok {
            // 第一候选为符号链接时必须被跳过，转而命中第二候选常规文件
            let resolved = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
            assert_eq!(resolved.source, FfmpegSource::Sidecar);
            assert_eq!(resolved.path.as_deref(), Some(fallback_c2.as_path()));

            // 移除第二候选后，仅有符号链接候选时应返回 None
            must_ok(fs::remove_file(&fallback_c2), "移除第二候选");
            let only_symlink = resolve_effective_ffmpeg_with_exe_dir(None, Some(&exe_dir));
            assert_eq!(only_symlink.source, FfmpegSource::None);
            assert_eq!(only_symlink.path, None);
        }

        #[cfg(windows)]
        let custom_link_ok = std::os::windows::fs::symlink_file(&real_bin, &symlink_custom).is_ok();
        #[cfg(unix)]
        let custom_link_ok = std::os::unix::fs::symlink(&real_bin, &symlink_custom).is_ok();

        if custom_link_ok {
            let safe_exe_dir = temp.path().join("app_with_real_sidecar");
            let real_sidecar = safe_exe_dir.join("ffmpeg.exe");
            write_stub_file(&real_sidecar);

            let resolved = resolve_effective_ffmpeg_with_exe_dir(
                Some(&symlink_custom.to_string_lossy()),
                Some(&safe_exe_dir),
            );
            assert_eq!(
                resolved.source,
                FfmpegSource::Sidecar,
                "符号链接型 custom ffmpeg 必须被拒绝并回退至合法 sidecar"
            );
            assert_eq!(resolved.path.as_deref(), Some(real_sidecar.as_path()));
        }
    }

    #[test]
    fn ffmpeg_source_serializes_as_snake_case() {
        assert_eq!(
            must_ok(serde_json::to_string(&FfmpegSource::Custom), "serialize custom"),
            "\"custom\""
        );
        assert_eq!(
            must_ok(serde_json::to_string(&FfmpegSource::Sidecar), "serialize sidecar"),
            "\"sidecar\""
        );
        assert_eq!(
            must_ok(
                serde_json::to_string(&FfmpegSource::SystemPath),
                "serialize system_path"
            ),
            "\"system_path\""
        );
        assert_eq!(
            must_ok(serde_json::to_string(&FfmpegSource::None), "serialize none"),
            "\"none\""
        );
    }

    #[test]
    fn system_path_probes_in_order_and_respects_custom_and_sidecar_priority() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let empty_exe_dir = temp.path().join("empty_exe");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");

        let dir_missing = temp.path().join("path_missing");
        let dir_as_dir = temp.path().join("path_dir_entry");
        must_ok(
            fs::create_dir_all(dir_as_dir.join(SYSTEM_PATH_FFMPEG_NAME)),
            "创建同名占位目录",
        );

        let dir_first = temp.path().join("path_first");
        let first_bin = dir_first.join(SYSTEM_PATH_FFMPEG_NAME);
        write_stub_file(&first_bin);

        let dir_second = temp.path().join("path_second");
        let second_bin = dir_second.join(SYSTEM_PATH_FFMPEG_NAME);
        write_stub_file(&second_bin);

        let joined_path = must_ok(
            std::env::join_paths([
                PathBuf::from("relative_bin_dir"),
                dir_missing,
                dir_as_dir,
                dir_first,
                dir_second,
            ]),
            "拼接 PATH 测试环境变量",
        );

        // 1. 无 custom 且无 sidecar -> 命中 PATH 中首个合法绝对目录的常规文件
        let sys_resolved = resolve_effective_ffmpeg_with_sources(
            None,
            Some(&empty_exe_dir),
            Some(joined_path.as_os_str()),
        );
        assert_eq!(sys_resolved.source, FfmpegSource::SystemPath);
        assert_eq!(sys_resolved.path.as_deref(), Some(first_bin.as_path()));
        assert!(sys_resolved.is_available());

        // 2. 存在合法 sidecar 时，Sidecar 优先于 SystemPath
        let sidecar_exe_dir = temp.path().join("sidecar_exe");
        let sidecar_bin = sidecar_exe_dir.join("ffmpeg.exe");
        write_stub_file(&sidecar_bin);
        let sidecar_over_sys = resolve_effective_ffmpeg_with_sources(
            None,
            Some(&sidecar_exe_dir),
            Some(joined_path.as_os_str()),
        );
        assert_eq!(sidecar_over_sys.source, FfmpegSource::Sidecar);
        assert_eq!(sidecar_over_sys.path.as_deref(), Some(sidecar_bin.as_path()));

        // 3. 存在合法 custom 时，Custom 优先于 Sidecar 与 SystemPath
        let custom_bin = temp.path().join("custom").join("ffmpeg.exe");
        write_stub_file(&custom_bin);
        let custom_str = custom_bin.to_string_lossy().into_owned();
        let custom_over_all = resolve_effective_ffmpeg_with_sources(
            Some(&custom_str),
            Some(&sidecar_exe_dir),
            Some(joined_path.as_os_str()),
        );
        assert_eq!(custom_over_all.source, FfmpegSource::Custom);
        assert_eq!(custom_over_all.path.as_deref(), Some(custom_bin.as_path()));

        // 4. resolve_effective_ffmpeg_with_exe_dir 必须隔离真实宿主 PATH
        let isolated = resolve_effective_ffmpeg_with_exe_dir(None, Some(&empty_exe_dir));
        assert_eq!(isolated.source, FfmpegSource::None);
        assert_eq!(isolated.path, None);
    }

    #[test]
    fn system_path_rejects_symlinks_and_wechat_source_directories() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let empty_exe_dir = temp.path().join("empty_exe");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");

        let xwechat_dir = temp.path().join("xwechat_files").join("all_users");
        write_stub_file(&xwechat_dir.join(SYSTEM_PATH_FFMPEG_NAME));

        let db_storage_dir = temp.path().join("acct_demo").join("DB_Storage");
        write_stub_file(&db_storage_dir.join(SYSTEM_PATH_FFMPEG_NAME));

        let mut dirs = vec![xwechat_dir.clone(), db_storage_dir];

        #[cfg(windows)]
        {
            let junction_dir = temp.path().join("path_junction_wechat");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_dir.to_string_lossy(),
                    &xwechat_dir.to_string_lossy(),
                ])
                .status();
            if status.is_ok_and(|s| s.success()) {
                dirs.push(junction_dir);
            }
        }

        let real_bin = temp.path().join("real").join(SYSTEM_PATH_FFMPEG_NAME);
        write_stub_file(&real_bin);
        let sym_dir = temp.path().join("path_symlink_dir");
        must_ok(fs::create_dir_all(&sym_dir), "创建符号链接测试目录");
        let sym_bin = sym_dir.join(SYSTEM_PATH_FFMPEG_NAME);
        #[cfg(windows)]
        let sym_ok = std::os::windows::fs::symlink_file(&real_bin, &sym_bin).is_ok();
        #[cfg(unix)]
        let sym_ok = std::os::unix::fs::symlink(&real_bin, &sym_bin).is_ok();
        if sym_ok {
            dirs.push(sym_dir);
        }

        let bad_path = must_ok(std::env::join_paths(&dirs), "拼接非法 PATH");
        let bad_res = resolve_effective_ffmpeg_with_sources(
            None,
            Some(&empty_exe_dir),
            Some(bad_path.as_os_str()),
        );
        assert_eq!(bad_res.source, FfmpegSource::None);
        assert_eq!(bad_res.path, None);

        // 若末尾追加合法目录，必须跳过前面所有非法目录并命中末尾合法目录
        let valid_dir = temp.path().join("valid_tail");
        let valid_bin = valid_dir.join(SYSTEM_PATH_FFMPEG_NAME);
        write_stub_file(&valid_bin);
        dirs.push(valid_dir);
        let mixed_path = must_ok(std::env::join_paths(&dirs), "拼接混合 PATH");
        let fallback_res = resolve_effective_ffmpeg_with_sources(
            None,
            Some(&empty_exe_dir),
            Some(mixed_path.as_os_str()),
        );
        assert_eq!(fallback_res.source, FfmpegSource::SystemPath);
        assert_eq!(fallback_res.path.as_deref(), Some(valid_bin.as_path()));
    }
}
