//! `add-release-bundle` 便携模式检测（`.memotrace-portable`）与运行期路径隔离。
//!
//! 当可执行文件同目录存在常规文件 `.memotrace-portable`（拒绝目录、符号链接及微信源目录内路径）时，
//! 应用切换为 `RuntimeMode::Portable`，将 `bootstrap.json` 与默认工作区完全隔离在程序同级的
//! `data/` 与 `workspace/` 目录，不触碰系统 `%LOCALAPPDATA%`。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigPaths};
use crate::ffmpeg;

/// 便携模式标记文件名（仅接受宿主可执行文件同目录的常规文件）。
pub const PORTABLE_MARKER_FILE: &str = ".memotrace-portable";

/// 应用当前运行形态（安装版或便携版）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMode {
    #[default]
    Installed,
    Portable,
}

/// 检测当前宿主运行形态（读取当前可执行文件所在目录）。
#[must_use]
pub fn detect_runtime_mode() -> RuntimeMode {
    let exe_dir = ffmpeg::current_exe_dir();
    detect_runtime_mode_in_dir(exe_dir.as_deref())
}

/// 在指定宿主目录中检测运行形态：
/// - `exe_dir` 必须非空、存在，且自身及其规范化路径均不落入微信源目录（`xwechat_files` / `db_storage`）；
/// - `<exe_dir>/.memotrace-portable` 必须存在且经 `fs::symlink_metadata` 确认为常规文件（拒绝符号链接与目录）。
#[must_use]
pub fn detect_runtime_mode_in_dir(exe_dir: Option<&Path>) -> RuntimeMode {
    let Some(dir) = exe_dir.filter(|p| !p.as_os_str().is_empty()) else {
        return RuntimeMode::Installed;
    };
    if !dir.is_dir() {
        return RuntimeMode::Installed;
    }
    if validate_safe_exe_dir(dir).is_err() {
        return RuntimeMode::Installed;
    }

    let marker = dir.join(PORTABLE_MARKER_FILE);
    let Ok(meta) = fs::symlink_metadata(&marker) else {
        return RuntimeMode::Installed;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return RuntimeMode::Installed;
    }
    let Ok(canonical_marker) = fs::canonicalize(&marker) else {
        return RuntimeMode::Installed;
    };
    if config::ensure_not_wechat_source_path_labeled(&canonical_marker, "便携模式标记文件").is_err()
    {
        return RuntimeMode::Installed;
    }

    RuntimeMode::Portable
}

/// 为便携模式解析隔离后的应用数据目录（`<exe_dir>/data`）与默认工作区（`<exe_dir>/workspace`）。
pub fn resolve_portable_paths(exe_dir: &Path) -> Result<ConfigPaths, String> {
    if exe_dir.as_os_str().is_empty() {
        return Err("便携模式程序目录不能为空".to_owned());
    }
    let base_dir = validate_safe_exe_dir(exe_dir)?;
    let app_data_dir =
        config::validate_path_outside_wechat_source(&base_dir.join("data"), "便携模式数据目录")?;
    let default_workspace_dir = config::validate_path_outside_wechat_source(
        &base_dir.join("workspace"),
        "便携模式工作目录",
    )?;

    if !default_workspace_dir.is_absolute() {
        return Err(format!(
            "便携模式工作目录必须为绝对路径: {}",
            default_workspace_dir.display()
        ));
    }

    Ok(ConfigPaths {
        app_data_dir,
        default_workspace_dir,
    })
}

fn validate_safe_exe_dir(exe_dir: &Path) -> Result<PathBuf, String> {
    let normalized = config::validate_path_outside_wechat_source(exe_dir, "便携模式程序目录")?;
    if normalized.exists() {
        let canonical = fs::canonicalize(&normalized)
            .map_err(|err| format!("规范化便携模式程序目录失败 ({}): {err}", normalized.display()))?;
        config::ensure_not_wechat_source_path_labeled(&canonical, "便携模式程序目录")?;
        if normalized.is_absolute() {
            Ok(normalized)
        } else {
            Ok(canonical)
        }
    } else if normalized.is_absolute() {
        Ok(normalized)
    } else {
        Err(format!(
            "便携模式程序目录必须为绝对路径: {}",
            normalized.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(val) => panic!("{ctx}: expected Err, got Ok({val:?})"),
            Err(err) => err,
        }
    }

    #[test]
    fn runtime_mode_serializes_as_snake_case() {
        assert_eq!(
            must_ok(serde_json::to_string(&RuntimeMode::Installed), "serialize installed"),
            "\"installed\""
        );
        assert_eq!(
            must_ok(serde_json::to_string(&RuntimeMode::Portable), "serialize portable"),
            "\"portable\""
        );
    }

    #[test]
    fn detects_portable_only_for_regular_marker_file_outside_wechat_source() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let exe_dir = temp.path().join("MemoTracePortable");
        must_ok(fs::create_dir_all(&exe_dir), "创建便携宿主目录");

        assert_eq!(detect_runtime_mode_in_dir(None), RuntimeMode::Installed);
        assert_eq!(
            detect_runtime_mode_in_dir(Some(Path::new(""))),
            RuntimeMode::Installed
        );
        assert_eq!(
            detect_runtime_mode_in_dir(Some(&exe_dir)),
            RuntimeMode::Installed
        );

        // 同名目录必须拒绝
        let marker = exe_dir.join(PORTABLE_MARKER_FILE);
        must_ok(fs::create_dir_all(&marker), "创建同名目录标记");
        assert_eq!(
            detect_runtime_mode_in_dir(Some(&exe_dir)),
            RuntimeMode::Installed
        );
        must_ok(fs::remove_dir(&marker), "移除目录标记");

        // 符号链接标记必须拒绝
        let outside = temp.path().join("outside_flag.txt");
        must_ok(fs::write(&outside, b"portable"), "写入外部文件");
        #[cfg(windows)]
        let symlink_ok = std::os::windows::fs::symlink_file(&outside, &marker).is_ok();
        #[cfg(unix)]
        let symlink_ok = std::os::unix::fs::symlink(&outside, &marker).is_ok();
        if symlink_ok {
            assert_eq!(
                detect_runtime_mode_in_dir(Some(&exe_dir)),
                RuntimeMode::Installed,
                "符号链接 .memotrace-portable 必须被拒绝"
            );
            must_ok(fs::remove_file(&marker), "清理符号链接标记");
        }

        // 常规文件标记生效，并解析为 <exe_dir>/data 与 <exe_dir>/workspace
        must_ok(fs::write(&marker, b""), "写入便携常规标记");
        assert_eq!(
            detect_runtime_mode_in_dir(Some(&exe_dir)),
            RuntimeMode::Portable
        );

        let portable_paths = must_ok(resolve_portable_paths(&exe_dir), "解析便携路径");
        assert_eq!(portable_paths.app_data_dir, exe_dir.join("data"));
        assert_eq!(portable_paths.default_workspace_dir, exe_dir.join("workspace"));
    }

    #[test]
    fn rejects_portable_marker_inside_wechat_source_dirs_and_junctions() {
        let temp = must_ok(TempDir::new(), "创建临时目录");

        let xwechat_dir = temp.path().join("xwechat_files").join("acct_demo");
        must_ok(fs::create_dir_all(&xwechat_dir), "创建模拟微信目录");
        must_ok(
            fs::write(xwechat_dir.join(PORTABLE_MARKER_FILE), b""),
            "写入微信目录内伪造标记",
        );
        assert_eq!(
            detect_runtime_mode_in_dir(Some(&xwechat_dir)),
            RuntimeMode::Installed
        );
        let err_xwechat = must_err(
            resolve_portable_paths(&xwechat_dir),
            "微信源目录内禁止解析便携路径",
        );
        assert!(err_xwechat.contains("xwechat_files"));

        let db_storage_dir = temp.path().join("acct_demo").join("DB_Storage");
        must_ok(fs::create_dir_all(&db_storage_dir), "创建模拟 db_storage 目录");
        must_ok(
            fs::write(db_storage_dir.join(PORTABLE_MARKER_FILE), b""),
            "写入 db_storage 内伪造标记",
        );
        assert_eq!(
            detect_runtime_mode_in_dir(Some(&db_storage_dir)),
            RuntimeMode::Installed
        );
        let err_db = must_err(
            resolve_portable_paths(&db_storage_dir),
            "db_storage 内禁止解析便携路径",
        );
        assert!(err_db.contains("DB_Storage"));

        #[cfg(windows)]
        {
            let junction_dir = temp.path().join("safe_portable_junction");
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
                assert_eq!(
                    detect_runtime_mode_in_dir(Some(&junction_dir)),
                    RuntimeMode::Installed,
                    "经目录联接指向 xwechat_files 的便携标记必须被拒绝"
                );
                let _ = must_err(
                    resolve_portable_paths(&junction_dir),
                    "目录联接指向微信目录时必须拒绝解析便携路径",
                );
            }
        }
    }
}
