#!/usr/bin/env python3
"""scripts/ci/audit_redlines.py 的完整单元测试。"""

from __future__ import annotations

import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import audit_redlines as audit  # noqa: E402


REPO_ROOT = Path(__file__).resolve().parents[2]


def _write_text(base: Path, rel_path: str, content: str) -> Path:
    target = base / rel_path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content, encoding="utf-8")
    return target


def _create_minimal_clean_repo(root: Path) -> None:
    _write_text(
        root,
        "Cargo.toml",
        """[workspace]
resolver = "2"
members = ["crates/core-key", "crates/core-media", "crates/cli"]

[workspace.lints.rust]
unsafe_code = "deny"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
""",
    )
    for rel in (
        "crates/core-key/Cargo.toml",
        "crates/core-media/Cargo.toml",
        "crates/cli/Cargo.toml",
    ):
        name = f"memotrace-{Path(rel).parent.name}"
        _write_text(
            root,
            rel,
            f"""[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[lints]
workspace = true
""",
        )
    _write_text(root, "crates/core-key/src/lib.rs", "pub fn ok() -> u32 { 0x0410 }\n")
    _write_text(
        root,
        "crates/core-key/src/win32_ffi.rs",
        "#![allow(unsafe_code)]\npub fn ffi_ok() {}\n",
    )
    _write_text(
        root,
        "crates/core-media/src/silk_ffi.rs",
        "#![allow(unsafe_code)]\npub fn silk_ok() {}\n",
    )
    _write_text(root, "crates/cli/src/main.rs", "fn main() {}\n")


class RealRepoRedlineTests(unittest.TestCase):
    """针对当前真实仓库的正例验证。"""

    def test_real_repo_passes_without_cargo_metadata(self) -> None:
        violations = audit.run_all_audits(REPO_ROOT, skip_cargo_metadata=True)
        self.assertEqual([], [v.format() for v in violations])

    def test_real_repo_passes_with_cargo_metadata(self) -> None:
        violations = audit.run_all_audits(REPO_ROOT, skip_cargo_metadata=False)
        self.assertEqual([], [v.format() for v in violations])


class WorkspaceLintsTests(unittest.TestCase):
    """门禁 1：Workspace Lints 守卫测试。"""

    def test_clean_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            self.assertEqual([], audit.audit_workspace_lints(root))

    def test_missing_or_weakened_root_lints_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "Cargo.toml",
                """[workspace]
members = ["crates/core-key"]

[workspace.lints.rust]
unsafe_code = "warn"

[workspace.lints.clippy]
unwrap_used = "deny"
""",
            )
            violations = audit.audit_workspace_lints(root)
            reasons = "\n".join(v.format() for v in violations)
            self.assertIn("unsafe_code", reasons)
            self.assertIn("expect_used", reasons)

    def test_crate_missing_lints_workspace_true_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "crates/core-key/Cargo.toml",
                """[package]
name = "memotrace-core-key"
version = "0.1.0"
edition = "2024"
""",
            )
            violations = audit.audit_workspace_lints(root)
            self.assertEqual(1, len(violations))
            self.assertEqual("crates/core-key/Cargo.toml", violations[0].path)


class CoreNetworkDepsTests(unittest.TestCase):
    """门禁 2a：cargo metadata 依赖树检查测试。"""

    @staticmethod
    def _build_metadata(
        *,
        core_dep_kinds: list[dict[str, object]] | None = None,
        dep_crate_name: str = "reqwest",
        transitive: bool = False,
        root_name: str = "memotrace-core-key",
    ) -> dict[str, object]:
        root_id = f"path+file:///repo/crates/root#{root_name}@0.1.0"
        helper_id = "registry+https://crates.io#helper@0.1.0"
        target_id = f"registry+https://crates.io#{dep_crate_name}@0.1.0"

        packages = [
            {"id": root_id, "name": root_name, "manifest_path": "crates/core-key/Cargo.toml"},
            {"id": target_id, "name": dep_crate_name},
        ]
        nodes: list[dict[str, object]] = []

        if transitive:
            packages.append({"id": helper_id, "name": "helper"})
            root_dep: dict[str, object] = {"pkg": helper_id}
            if core_dep_kinds is not None:
                root_dep["dep_kinds"] = core_dep_kinds
            nodes.append({"id": root_id, "deps": [root_dep]})
            nodes.append({
                "id": helper_id,
                "deps": [{"pkg": target_id, "dep_kinds": [{"kind": None}]}],
            })
        else:
            root_dep = {"pkg": target_id}
            if core_dep_kinds is not None:
                root_dep["dep_kinds"] = core_dep_kinds
            nodes.append({"id": root_id, "deps": [root_dep]})

        nodes.append({"id": target_id, "deps": []})
        return {"packages": packages, "resolve": {"nodes": nodes}}

    def test_direct_normal_network_dep_rejected(self) -> None:
        for dep_kinds in ([{"kind": None}], [{"kind": "normal"}], [], None):
            meta = self._build_metadata(core_dep_kinds=dep_kinds, dep_crate_name="reqwest")
            violations = audit.audit_cargo_metadata_dict(meta)
            self.assertEqual(1, len(violations), f"failed for dep_kinds={dep_kinds}")
            self.assertIn("reqwest", violations[0].reason)

    def test_transitive_normal_network_dep_rejected(self) -> None:
        meta = self._build_metadata(
            core_dep_kinds=[{"kind": None}],
            dep_crate_name="rustls",
            transitive=True,
        )
        violations = audit.audit_cargo_metadata_dict(meta)
        self.assertEqual(1, len(violations))
        self.assertIn("memotrace-core-key -> helper -> rustls", violations[0].reason)

    def test_dev_and_build_deps_ignored(self) -> None:
        for kind in ("dev", "build"):
            meta = self._build_metadata(core_dep_kinds=[{"kind": kind}], dep_crate_name="hyper")
            self.assertEqual([], audit.audit_cargo_metadata_dict(meta))

    def test_non_core_crate_ignored(self) -> None:
        meta = self._build_metadata(
            core_dep_kinds=[{"kind": None}],
            dep_crate_name="reqwest",
            root_name="memotrace-cli",
        )
        self.assertEqual([], audit.audit_cargo_metadata_dict(meta))


class CoreNetworkSourceAndPrivilegeTests(unittest.TestCase):
    """门禁 2b 与 门禁 3：源码审计、注释/cfg(test) 剔除与 unsafe 白名单测试。"""

    def test_cfg_test_and_nested_comments_do_not_false_positive(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "crates/core-key/src/lib.rs",
                """// std::net::TcpStream and PROCESS_ALL_ACCESS in line comment
/* outer comment /* nested TcpStream WriteProcessMemory */ still comment */
pub fn keep_raw_string() -> &'static str {
    r#"/* not a comment */"#
}

#[cfg(test)]
mod tests {
    const PROCESS_ALL_ACCESS: u32 = 0x001F_0FFF;
    fn check_net() {
        let _ = "std::net::TcpStream";
        let _ = std::net::Ipv4Addr::LOCALHOST;
    }
}
""",
            )
            self.assertEqual([], audit.audit_core_network_source(root))
            self.assertEqual([], audit.audit_win32_permissions_and_unsafe(root))

    def test_production_network_code_rejected_with_line_number(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "crates/core-media/build.rs",
                """fn main() {
    // comment line
    let _ = "URLDownloadToFileW";
}
""",
            )
            _write_text(
                root,
                "crates/core-key/src/net_bad.rs",
                """pub fn bad() {
    use std::net::TcpStream;
    let _ = WinHttpOpen;
}
""",
            )
            violations = audit.audit_core_network_source(root)
            formatted = [v.format() for v in violations]
            self.assertTrue(any("crates/core-media/build.rs:3:" in f for f in formatted))
            self.assertTrue(any("crates/core-key/src/net_bad.rs:2:" in f for f in formatted))
            self.assertTrue(any("crates/core-key/src/net_bad.rs:3:" in f for f in formatted))

    def test_production_privilege_escalation_rejected_and_cfg_test_allowed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "crates/core-key/src/scanner.rs",
                """pub fn prod_bad() -> u32 {
    let _ = WriteProcessMemory;
    0x1F0FFF
}

#[cfg(test)]
mod tests {
    const PROCESS_ALL_ACCESS: u32 = 0x001F_0FFF;
}
""",
            )
            violations = audit.audit_win32_permissions_and_unsafe(root)
            formatted = [v.format() for v in violations]
            self.assertEqual(2, len(violations))
            self.assertTrue(any("crates/core-key/src/scanner.rs:2:" in f for f in formatted))
            self.assertTrue(any("crates/core-key/src/scanner.rs:3:" in f for f in formatted))

    def test_allow_unsafe_code_whitelist_enforced_including_tests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            # 注释中的 allow(unsafe_code) 应放行
            _write_text(
                root,
                "crates/core-key/src/scanner.rs",
                "// #[allow(unsafe_code)]\npub fn ok() {}\n",
            )
            self.assertEqual([], audit.audit_win32_permissions_and_unsafe(root))

            # 非白名单生产文件与集成测试文件均应拦截
            _write_text(
                root,
                "crates/core-key/src/scanner.rs",
                "#[allow(unsafe_code)]\npub fn bad() {}\n",
            )
            _write_text(
                root,
                "crates/cli/tests/e2e.rs",
                "#![ allow ( unsafe_code ) ]\n#[test]\nfn t() {}\n",
            )
            violations = audit.audit_win32_permissions_and_unsafe(root)
            paths = {v.path for v in violations}
            self.assertEqual(
                {"crates/core-key/src/scanner.rs", "crates/cli/tests/e2e.rs"},
                paths,
            )

    def test_silk_vendor_c_dir_skipped(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            _write_text(
                root,
                "crates/core-media/vendor/silk/dummy.rs",
                "#[allow(unsafe_code)]\nconst X: u32 = PROCESS_ALL_ACCESS;\n",
            )
            self.assertEqual([], audit.audit_win32_permissions_and_unsafe(root))


class PrivacyAndBinaryGateTests(unittest.TestCase):
    """门禁 4：Git 跟踪文件隐私与大二进制门禁测试。"""

    def test_forbidden_extensions_and_filenames_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad_files = [
                "sample/contact.db",
                "sample/contact.db-wal",
                "sample/data.dat",
                "sample/voice.silk",
                "bin/tool.exe",
                "bin/archive.7z",
                "kvcomm/key_123456.statistic",
                "tools/ffmpeg",
                "tools/ffmpeg-7.0.tar.xz",
            ]
            for rel in bad_files:
                _write_text(root, rel, "placeholder")
            _write_text(root, "src/ffmpeg_sidecar.rs", "pub fn ok() {}\n")
            _write_text(root, "docs/ffmpeg-guide.md", "# Guide\n")

            violations = audit.audit_tracked_privacy_and_binaries(root)
            violated_paths = {v.path for v in violations}
            self.assertEqual(set(bad_files), violated_paths)

    def test_file_size_limits_and_lockfile_exception(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            big_txt = root / "notes/big.txt"
            big_txt.parent.mkdir(parents=True, exist_ok=True)
            big_txt.write_bytes(b"a" * (512 * 1024 + 1))

            ok_lock = root / "Cargo.lock"
            ok_lock.write_bytes(b"a" * (600 * 1024))

            bad_lock = root / "sub/package-lock.json"
            bad_lock.parent.mkdir(parents=True, exist_ok=True)
            bad_lock.write_bytes(b"a" * (2 * 1024 * 1024 + 1))

            violations = audit.audit_tracked_privacy_and_binaries(root)
            violated_paths = {v.path for v in violations}
            self.assertEqual({"notes/big.txt", "sub/package-lock.json"}, violated_paths)

    def test_text_privacy_scan_catches_real_leaks_and_allows_synthetic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_text(
                root,
                "src/clean.rs",
                """pub const SYNTH_1: &str = "wxid_synthetic_self_0001";
pub const SYNTH_2: &str = "wxid_test12345678";
pub const SYNTH_3: &str = "wxid_abc123_4f2a";
pub const SYNTH_4: &str = "wxid_alice";
""",
            )
            _write_text(
                root,
                "docs/leak.txt",
                """-----BEGIN RSA PRIVATE KEY-----
real id: wxid_k9m2p4q8r1s5
suffixed id: wxid_k9m2p4q8r1s5_9a0f
path: C:\\Users\\zhangsan\\Documents\\xwechat_files\\wxid_k9m2p4q8r1s5\\db_storage
""",
            )
            # scripts/ci/ 与 silk vendor 应跳过文本内容扫描
            _write_text(
                root,
                "scripts/ci/helper.py",
                "SAMPLE = '-----BEGIN RSA PRIVATE KEY----- wxid_k9m2p4q8r1s5'\n",
            )

            violations = audit.audit_tracked_privacy_and_binaries(root)
            rules = {v.rule for v in violations}
            self.assertEqual(
                {"private-key-leak", "real-wxid-leak", "personal-xwechat-path"},
                rules,
            )
            self.assertTrue(all(v.path == "docs/leak.txt" for v in violations))


class CliContractTests(unittest.TestCase):
    """CLI 参数与退出码契约测试。"""

    def test_cli_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_clean_repo(root)
            out_ok = io.StringIO()
            with contextlib.redirect_stdout(out_ok):
                rc_ok = audit.main(["--repo-root", str(root), "--skip-cargo-metadata"])
            self.assertEqual(0, rc_ok)
            self.assertIn("PASSED", out_ok.getvalue())

            _write_text(root, "crates/core-key/src/bad.rs", "pub fn f() { let _ = 0x1F0FFF; }\n")
            err_fail = io.StringIO()
            with contextlib.redirect_stderr(err_fail):
                rc_fail = audit.main(["--repo-root", str(root), "--skip-cargo-metadata"])
            self.assertNotEqual(0, rc_fail)
            self.assertIn("crates/core-key/src/bad.rs:1:", err_fail.getvalue())


if __name__ == "__main__":
    unittest.main()
