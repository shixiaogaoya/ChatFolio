#!/usr/bin/env python3
"""发布流水线 4 个纯标准库脚本的全面离线单元测试。"""

from __future__ import annotations

import base64
import contextlib
import io
import json
from pathlib import Path
import stat
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_portable_zip as portable_builder  # noqa: E402
import generate_release_metadata as meta_gen  # noqa: E402
import prepare_release_config as cfg_prep  # noqa: E402
import verify_release_bundle as verifier  # noqa: E402


REPO_ROOT = Path(__file__).resolve().parents[2]
SYNTHETIC_MINISIGN_PUBKEY = base64.b64encode(b"RW" + b"K" * 40).decode("ascii")


def _run_main(module: object, argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = module.main(argv)  # type: ignore[attr-defined]
    return code, stdout.getvalue(), stderr.getvalue()


def _create_minimal_repo(root: Path, *, version: str = "0.1.0") -> None:
    (root / "src-tauri").mkdir(parents=True, exist_ok=True)
    (root / "docs").mkdir(parents=True, exist_ok=True)
    (root / "scripts" / "ci").mkdir(parents=True, exist_ok=True)

    (root / "Cargo.toml").write_text(
        f'[workspace]\nmembers = ["src-tauri"]\n\n[workspace.package]\nversion = "{version}"\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "Cargo.toml").write_text(
        f'[package]\nname = "memotrace-app"\nversion = "{version}"\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "tauri.conf.json").write_text(
        json.dumps(
            {
                "productName": "MemoTrace",
                "version": version,
                "bundle": {
                    "active": True,
                    "targets": "all",
                    "windows": {"nsis": {"installMode": "currentUser"}},
                },
            }
        ),
        encoding="utf-8",
    )
    (root / "package.json").write_text(
        json.dumps({"name": "memotrace-app", "version": version}),
        encoding="utf-8",
    )
    (root / "LICENSE").write_text("MIT License\n", encoding="utf-8")
    (root / "THIRD_PARTY_NOTICES.md").write_text("# Third Party Notices\nMIT / BSD / LGPL\n", encoding="utf-8")
    (root / "docs" / "release.md").write_text("# Release Guide\n", encoding="utf-8")
    real_manifest = (REPO_ROOT / "scripts" / "ci" / "ffmpeg-manifest.json").read_text(encoding="utf-8")
    (root / "scripts" / "ci" / "ffmpeg-manifest.json").write_text(real_manifest, encoding="utf-8")


def _build_valid_dist(root: Path, *, version: str = "0.1.0", include_updater: bool = True) -> Path:
    dist_dir = root / "dist"
    dist_dir.mkdir(parents=True, exist_ok=True)
    stage = root / "stage"
    stage.mkdir(parents=True, exist_ok=True)

    app_exe = stage / "MemoTrace.exe"
    ffmpeg_exe = stage / "ffmpeg-x86_64-pc-windows-msvc.exe"
    ffmpeg_notice = stage / "THIRD_PARTY_FFMPEG_LGPL.txt"
    app_exe.write_bytes(b"MZ-synthetic-app")
    ffmpeg_exe.write_bytes(b"MZ-synthetic-ffmpeg-lgpl")
    ffmpeg_notice.write_text("FFmpeg LGPL-2.1-or-later\n", encoding="utf-8")

    portable_zip = dist_dir / f"MemoTrace-{version}-windows-x64-portable.zip"
    portable_builder.build_portable_zip(
        app_exe=app_exe,
        ffmpeg_exe=ffmpeg_exe,
        license_file=root / "LICENSE",
        third_party_notices=root / "THIRD_PARTY_NOTICES.md",
        ffmpeg_notice=ffmpeg_notice,
        output_zip=portable_zip,
        version=version,
    )

    nsis_exe = dist_dir / f"MemoTrace_{version}_x64-setup.exe"
    nsis_exe.write_bytes(b"MZ-synthetic-nsis-installer")

    if include_updater:
        sig_file = dist_dir / f"MemoTrace_{version}_x64-setup.exe.sig"
        sig_file.write_text("dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZQo=\n", encoding="utf-8")
        meta_gen.generate_latest_json(
            dist_dir=dist_dir,
            nsis_exe=nsis_exe,
            sig_file=sig_file,
            version=version,
            download_base_url=f"https://github.com/example/MemoTrace/releases/download/v{version}",
            notes=f"Release v{version} notes",
        )
    meta_gen.generate_sha256sums(dist_dir)
    return dist_dir


class PrepareReleaseConfigTests(unittest.TestCase):
    def test_generates_overlay_without_and_with_updater(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out1 = root / "overlay-dry.json"
            code1, _stdout1, stderr1 = _run_main(cfg_prep, ["--output", str(out1)])
            self.assertEqual(0, code1, msg=stderr1)
            data1 = json.loads(out1.read_text(encoding="utf-8"))
            self.assertEqual(["binaries/ffmpeg"], data1["bundle"]["externalBin"])
            self.assertEqual(["nsis"], data1["bundle"]["targets"])
            self.assertNotIn("createUpdaterArtifacts", data1["bundle"])
            self.assertNotIn("plugins", data1)

            out2 = root / "overlay-signed.json"
            code2, _stdout2, stderr2 = _run_main(
                cfg_prep,
                [
                    "--output",
                    str(out2),
                    "--updater-pubkey",
                    SYNTHETIC_MINISIGN_PUBKEY,
                    "--endpoints",
                    "https://github.com/example/MemoTrace/releases/latest/download/latest.json",
                    "--require-updater",
                ],
            )
            self.assertEqual(0, code2, msg=stderr2)
            data2 = json.loads(out2.read_text(encoding="utf-8"))
            self.assertTrue(data2["bundle"]["createUpdaterArtifacts"])
            self.assertEqual(SYNTHETIC_MINISIGN_PUBKEY, data2["plugins"]["updater"]["pubkey"])
            self.assertEqual(
                ["https://github.com/example/MemoTrace/releases/latest/download/latest.json"],
                data2["plugins"]["updater"]["endpoints"],
            )

    def test_rejects_placeholder_pubkey_http_endpoint_and_base_config_overwrite(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # 拒绝覆盖基础 tauri.conf.json
            code_base, _o, err_base = _run_main(cfg_prep, ["--output", str(root / "tauri.conf.json")])
            self.assertNotEqual(0, code_base)
            self.assertIn("tauri.conf.json", err_base)

            # 拒绝占位符公钥
            code_ph, _o, err_ph = _run_main(
                cfg_prep,
                [
                    "--output",
                    str(root / "o1.json"),
                    "--updater-pubkey",
                    "REPLACE_ME_PUBKEY",
                    "--endpoints",
                    "https://example.com/latest.json",
                ],
            )
            self.assertNotEqual(0, code_ph)
            self.assertIn("占位符", err_ph)

            # 拒绝非 HTTPS 端点
            code_http, _o, err_http = _run_main(
                cfg_prep,
                [
                    "--output",
                    str(root / "o2.json"),
                    "--updater-pubkey",
                    SYNTHETIC_MINISIGN_PUBKEY,
                    "--endpoints",
                    "http://example.com/latest.json",
                ],
            )
            self.assertNotEqual(0, code_http)
            self.assertIn("https://", err_http)


class PortableZipAndMetadataTests(unittest.TestCase):
    def test_build_portable_zip_contains_all_required_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root)
            dist = _build_valid_dist(root, version="0.1.0", include_updater=True)
            zpath = dist / "MemoTrace-0.1.0-windows-x64-portable.zip"
            self.assertTrue(zpath.is_file())
            with zipfile.ZipFile(zpath, "r") as zf:
                names = set(zf.namelist())
            self.assertEqual(verifier.REQUIRED_PORTABLE_MEMBERS, names)

    def test_metadata_rejects_http_url_and_private_key_in_sig(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dist = root / "dist"
            dist.mkdir()
            nsis = dist / "MemoTrace_0.1.0_x64-setup.exe"
            nsis.write_bytes(b"MZ-nsis")
            sig = dist / "MemoTrace_0.1.0_x64-setup.exe.sig"
            sig.write_text("sig-content\n", encoding="utf-8")

            code_http, _o, err_http = _run_main(
                meta_gen,
                [
                    "--dist-dir",
                    str(dist),
                    "--nsis-exe",
                    str(nsis),
                    "--sig-file",
                    str(sig),
                    "--version",
                    "0.1.0",
                    "--download-base-url",
                    "http://example.com/releases/v0.1.0",
                ],
            )
            self.assertNotEqual(0, code_http)
            self.assertIn("https://", err_http)

            sig.write_text("-----BEGIN RSA PRIVATE KEY-----\nabc\n", encoding="utf-8")
            code_key, _o, err_key = _run_main(
                meta_gen,
                [
                    "--dist-dir",
                    str(dist),
                    "--nsis-exe",
                    str(nsis),
                    "--sig-file",
                    str(sig),
                    "--version",
                    "0.1.0",
                    "--download-base-url",
                    "https://example.com/releases/v0.1.0",
                ],
            )
            self.assertNotEqual(0, code_key)
            self.assertIn("私钥", err_key)


class VerifyReleaseBundleTests(unittest.TestCase):
    def test_valid_repo_and_dist_pass_full_verification(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            dist = _build_valid_dist(root, version="0.1.0", include_updater=True)

            code_repo, _o, err_repo = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertEqual(0, code_repo, msg=err_repo)

            code_dist, _o2, err_dist = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root),
                    "--dist-dir",
                    str(dist),
                    "--tag",
                    "v0.1.0",
                    "--require-updater",
                ],
            )
            self.assertEqual(0, code_dist, msg=err_dist)

    def test_rejects_version_mismatch_and_hardcoded_base_config(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            (root / "package.json").write_text(
                json.dumps({"name": "memotrace-app", "version": "0.2.0"}),
                encoding="utf-8",
            )
            code, _o, err = _run_main(verifier, ["--repo-root", str(root), "--repo-only"])
            self.assertNotEqual(0, code)
            self.assertIn("四方版本号不一致", err)

            (root / "package.json").write_text(
                json.dumps({"name": "memotrace-app", "version": "0.1.0"}),
                encoding="utf-8",
            )
            (root / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["src-tauri"]\n\n[workspace.package]\nversion = "0.1.0-m0"\n',
                encoding="utf-8",
            )
            code_ws, _o_ws, err_ws = _run_main(verifier, ["--repo-root", str(root), "--repo-only"])
            self.assertNotEqual(0, code_ws)
            self.assertIn("四方版本号不一致", err_ws)

            (root / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["src-tauri"]\n\n[workspace.package]\nversion = "0.1.0"\n',
                encoding="utf-8",
            )
            (root / "src-tauri" / "tauri.conf.json").write_text(
                json.dumps(
                    {
                        "version": "0.1.0",
                        "bundle": {"externalBin": ["binaries/ffmpeg"], "createUpdaterArtifacts": True},
                    }
                ),
                encoding="utf-8",
            )
            code2, _o2, err2 = _run_main(verifier, ["--repo-root", str(root), "--repo-only"])
            self.assertNotEqual(0, code2)
            self.assertIn("externalBin", err2)
            self.assertIn("createUpdaterArtifacts", err2)

    def test_rejects_privacy_files_real_wxid_zip_slip_and_hash_tampering(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            dist = _build_valid_dist(root, version="0.1.0", include_updater=True)

            # 1) Portable ZIP 中混入 .db 与真实 wxid
            zpath = dist / "MemoTrace-0.1.0-windows-x64-portable.zip"
            with zipfile.ZipFile(zpath, "a") as zf:
                zf.writestr("xwechat_files/message_0.db", b"sqlite")
                zf.writestr("leak.txt", "account=wxid_z9x8c7v6b5n4m3\n")
            meta_gen.generate_sha256sums(dist)

            code, _o, err = _run_main(
                verifier, ["--repo-root", str(root), "--dist-dir", str(dist)]
            )
            self.assertNotEqual(0, code)
            self.assertIn("forbidden-ext", err)
            self.assertIn("real-wxid", err)

            # 2) 篡改 SHA256SUMS.txt
            dist2 = _build_valid_dist(root, version="0.1.0", include_updater=True)
            sums = dist2 / "SHA256SUMS.txt"
            sums.write_text(
                sums.read_text(encoding="utf-8").replace("a", "b", 1)
                if "a" in sums.read_text(encoding="utf-8")
                else "0" * 64 + "  MemoTrace_0.1.0_x64-setup.exe\n",
                encoding="utf-8",
            )
            code2, _o2, err2 = _run_main(
                verifier, ["--repo-root", str(root), "--dist-dir", str(dist2)]
            )
            self.assertNotEqual(0, code2)
            self.assertIn("hash-mismatch", err2)

            # 3) Portable ZIP 包含符号链接成员
            dist3 = _build_valid_dist(root, version="0.1.0", include_updater=False)
            zpath3 = dist3 / "MemoTrace-0.1.0-windows-x64-portable.zip"
            with zipfile.ZipFile(zpath3, "a") as zf:
                sym = zipfile.ZipInfo("evil-link")
                sym.create_system = 3
                sym.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(sym, "/etc/passwd")
            meta_gen.generate_sha256sums(dist3)
            code3, _o3, err3 = _run_main(
                verifier, ["--repo-root", str(root), "--dist-dir", str(dist3)]
            )
            self.assertNotEqual(0, code3)
            self.assertIn("zip-symlink", err3)

            # 4) latest.json URL 安装包文件名大小写不匹配（Windows NTFS 下亦须精确拦截）
            dist4 = _build_valid_dist(root, version="0.1.0", include_updater=True)
            latest_path = dist4 / "latest.json"
            latest_obj = json.loads(latest_path.read_text(encoding="utf-8"))
            latest_obj["platforms"]["windows-x86_64"]["url"] = (
                "https://github.com/example/MemoTrace/releases/download/v0.1.0/memotrace_0.1.0_x64-setup.exe"
            )
            latest_path.write_text(
                json.dumps(latest_obj, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
            )
            meta_gen.generate_sha256sums(dist4)
            code4, _o4, err4 = _run_main(
                verifier,
                ["--repo-root", str(root), "--dist-dir", str(dist4), "--require-updater"],
            )
            self.assertNotEqual(0, code4)
            self.assertIn("missing-target", err4)

    def test_prerelease_tag_matching_behavior(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            dist = _build_valid_dist(root, version="0.1.0", include_updater=False)

            # 1) 默认模式严格拒绝带预发布后缀的 tag
            code_strict, _o1, err_strict = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only", "--tag", "v0.1.0-rc.1"]
            )
            self.assertNotEqual(0, code_strict)
            self.assertIn("tag-mismatch", err_strict)

            # 2) 开启 --allow-prerelease-tag 后，v0.1.0-rc.1 在 --repo-only 与 --dist-dir 下均通过
            code_pre_repo, _o2, err_pre_repo = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root),
                    "--repo-only",
                    "--tag",
                    "v0.1.0-rc.1",
                    "--allow-prerelease-tag",
                ],
            )
            self.assertEqual(0, code_pre_repo, msg=err_pre_repo)

            code_pre_dist, _o3, err_pre_dist = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root),
                    "--dist-dir",
                    str(dist),
                    "--tag",
                    "v0.1.0-rc.1",
                    "--allow-prerelease-tag",
                ],
            )
            self.assertEqual(0, code_pre_dist, msg=err_pre_dist)

            # 3) 即使开启 --allow-prerelease-tag，跨主版本或非 SemVer 连字符后缀仍被拒绝
            for bad_tag in ("v0.2.0-rc.1", "v0.1.0rc1"):
                code_bad, _o4, err_bad = _run_main(
                    verifier,
                    [
                        "--repo-root",
                        str(root),
                        "--repo-only",
                        "--tag",
                        bad_tag,
                        "--allow-prerelease-tag",
                    ],
                )
                self.assertNotEqual(0, code_bad, msg=f"bad_tag={bad_tag}")
                self.assertIn("tag-mismatch", err_bad)


if __name__ == "__main__":
    unittest.main()
