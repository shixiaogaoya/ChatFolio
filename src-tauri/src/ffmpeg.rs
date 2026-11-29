//! 生效 `ffmpeg` 可执行文件解析（自定义本机路径 > 内置 LGPL sidecar > 降级无 `ffmpeg`）。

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

/// 当前生效的 `ffmpeg` 来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FfmpegSource {
    Custom,
    Sidecar,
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

/// 依据全局配置的 `configured_path` 与当前宿主可执行文件目录解析生效 `ffmpeg`。
///
/// 优先级：`Custom`（用户显式配置且通过合法性与常规文件校验）> `Sidecar`（宿主同级或
/// `binaries/` 下的内置 LGPL sidecar）> `None`（诚实降级 `FallbackThumbnail`）。
#[must_use]
pub fn resolve_effective_ffmpeg(configured_path: Option<&str>) -> EffectiveFfmpeg {
    let exe_dir = current_exe_dir();
    resolve_effective_ffmpeg_with_exe_dir(configured_path, exe_dir.as_deref())
}

/// 使用显式 `exe_dir` 解析生效 `ffmpeg`（便于离线单元测试隔离真实宿主目录）。
#[must_use]
pub fn resolve_effective_ffmpeg_with_exe_dir(
    configured_path: Option<&str>,
    exe_dir: Option<&Path>,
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

fn probe_sidecar_in_exe_dir(exe_dir: &Path) -> Option<PathBuf> {
    if exe_dir.as_os_str().is_empty() {
        return None;
    }

    for segments in SIDECAR_CANDIDATES {
        let mut candidate = exe_dir.to_path_buf();
        for segment in *segments {
            candidate.push(segment);
        }

        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }

        let Ok(normalized) =
            config::validate_path_outside_wechat_source(&candidate, "内置 ffmpeg sidecar")
        else {
            continue;
        };
        let Ok(canonical) = fs::canonicalize(&normalized) else {
            continue;
        };
        if config::ensure_not_wechat_source_path_labeled(&canonical, "内置 ffmpeg sidecar")
            .is_err()
        {
            continue;
        }

        let resolved = if normalized.is_absolute() {
            normalized
        } else {
            canonical
        };
        return Some(resolved);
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
            must_ok(serde_json::to_string(&FfmpegSource::None), "serialize none"),
            "\"none\""
        );
    }
}
