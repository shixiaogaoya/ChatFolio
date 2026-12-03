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
import generate_release_notes as notes_gen  # noqa: E402
import prepare_release_config as cfg_prep  # noqa: E402
import verify_release_bundle as verifier  # noqa: E402
import wait_ci_bundle as ci_waiter  # noqa: E402


REPO_ROOT = Path(__file__).resolve().parents[2]
SYNTHETIC_MINISIGN_PUBKEY = base64.b64encode(b"RW" + b"K" * 40).decode("ascii")
SYNTHETIC_SHA_A = "a" * 40
SYNTHETIC_SHA_B = "b" * 40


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
        f'[package]\nname = "chatfolio-app"\nversion = "{version}"\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "tauri.conf.json").write_text(
        json.dumps(
            {
                "productName": "ChatFolio",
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
        json.dumps({"name": "chatfolio-app", "version": version}),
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

    app_exe = stage / "ChatFolio.exe"
    ffmpeg_exe = stage / "ffmpeg-x86_64-pc-windows-msvc.exe"
    ffmpeg_notice = stage / "THIRD_PARTY_FFMPEG_LGPL.txt"
    app_exe.write_bytes(b"MZ-synthetic-app")
    ffmpeg_exe.write_bytes(b"MZ-synthetic-ffmpeg-lgpl")
    ffmpeg_notice.write_text("FFmpeg LGPL-2.1-or-later\n", encoding="utf-8")

    portable_zip = dist_dir / f"ChatFolio-{version}-windows-x64-portable.zip"
    portable_builder.build_portable_zip(
        app_exe=app_exe,
        ffmpeg_exe=ffmpeg_exe,
        license_file=root / "LICENSE",
        third_party_notices=root / "THIRD_PARTY_NOTICES.md",
        ffmpeg_notice=ffmpeg_notice,
        output_zip=portable_zip,
        version=version,
        flavor="full",
    )

    lite_portable_zip = dist_dir / f"ChatFolio-{version}-windows-x64-lite-portable.zip"
    portable_builder.build_portable_zip(
        app_exe=app_exe,
        license_file=root / "LICENSE",
        third_party_notices=root / "THIRD_PARTY_NOTICES.md",
        output_zip=lite_portable_zip,
        version=version,
        flavor="lite",
    )

    nsis_exe = dist_dir / f"ChatFolio_{version}_x64-setup.exe"
    nsis_exe.write_bytes(b"MZ-synthetic-nsis-installer-full-payload")
    lite_nsis_exe = dist_dir / f"ChatFolio_{version}_x64-lite-setup.exe"
    lite_nsis_exe.write_bytes(b"MZ-synthetic-nsis-lite")

    if include_updater:
        sig_file = dist_dir / f"ChatFolio_{version}_x64-setup.exe.sig"
        sig_file.write_text("dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZQo=\n", encoding="utf-8")
        lite_sig_file = dist_dir / f"ChatFolio_{version}_x64-lite-setup.exe.sig"
        lite_sig_file.write_text("dW50cnVzdGVkIGNvbW1lbnQ6IGxpdGUtc2lnbmF0dXJlCg==\n", encoding="utf-8")
        meta_gen.generate_latest_json(
            dist_dir=dist_dir,
            nsis_exe=nsis_exe,
            sig_file=sig_file,
            lite_nsis_exe=lite_nsis_exe,
            lite_sig_file=lite_sig_file,
            version=version,
            download_base_url=f"https://github.com/example/ChatFolio/releases/download/v{version}",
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
                    "https://github.com/example/ChatFolio/releases/latest/download/latest.json",
                    "--require-updater",
                ],
            )
            self.assertEqual(0, code2, msg=stderr2)
            data2 = json.loads(out2.read_text(encoding="utf-8"))
            self.assertTrue(data2["bundle"]["createUpdaterArtifacts"])
            self.assertEqual(SYNTHETIC_MINISIGN_PUBKEY, data2["plugins"]["updater"]["pubkey"])
            self.assertEqual(
                ["https://github.com/example/ChatFolio/releases/latest/download/latest.json"],
                data2["plugins"]["updater"]["endpoints"],
            )

            out3 = root / "overlay-lite-signed.json"
            code3, _stdout3, stderr3 = _run_main(
                cfg_prep,
                [
                    "--flavor",
                    "lite",
                    "--output",
                    str(out3),
                    "--updater-pubkey",
                    SYNTHETIC_MINISIGN_PUBKEY,
                    "--endpoints",
                    "https://github.com/example/ChatFolio/releases/latest/download/latest.json",
                    "--require-updater",
                ],
            )
            self.assertEqual(0, code3, msg=stderr3)
            data3 = json.loads(out3.read_text(encoding="utf-8"))
            self.assertNotIn("externalBin", data3["bundle"])
            self.assertEqual(["nsis"], data3["bundle"]["targets"])
            self.assertTrue(data3["bundle"]["createUpdaterArtifacts"])
            self.assertEqual(SYNTHETIC_MINISIGN_PUBKEY, data3["plugins"]["updater"]["pubkey"])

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
            zpath = dist / "ChatFolio-0.1.0-windows-x64-portable.zip"
            self.assertTrue(zpath.is_file())
            with zipfile.ZipFile(zpath, "r") as zf:
                names = set(zf.namelist())
            self.assertEqual(verifier.REQUIRED_PORTABLE_MEMBERS, names)

            lite_zpath = dist / "ChatFolio-0.1.0-windows-x64-lite-portable.zip"
            self.assertTrue(lite_zpath.is_file())
            with zipfile.ZipFile(lite_zpath, "r") as zf:
                lite_names = set(zf.namelist())
                lite_readme = zf.read("README-PORTABLE.txt").decode("utf-8")
            self.assertEqual(verifier.REQUIRED_LITE_PORTABLE_MEMBERS, lite_names)
            self.assertIn("纯净版", lite_readme)

            latest_obj = json.loads((dist / "latest.json").read_text(encoding="utf-8"))
            self.assertIn("windows-x86_64", latest_obj["platforms"])
            self.assertIn("windows-x86_64-lite", latest_obj["platforms"])
            self.assertTrue(
                latest_obj["platforms"]["windows-x86_64-lite"]["url"].endswith(
                    "ChatFolio_0.1.0_x64-lite-setup.exe"
                )
            )

    def test_metadata_rejects_http_url_and_private_key_in_sig(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dist = root / "dist"
            dist.mkdir()
            nsis = dist / "ChatFolio_0.1.0_x64-setup.exe"
            nsis.write_bytes(b"MZ-nsis")
            sig = dist / "ChatFolio_0.1.0_x64-setup.exe.sig"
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
                json.dumps({"name": "chatfolio-app", "version": "0.2.0"}),
                encoding="utf-8",
            )
            code, _o, err = _run_main(verifier, ["--repo-root", str(root), "--repo-only"])
            self.assertNotEqual(0, code)
            self.assertIn("四方版本号不一致", err)

            (root / "package.json").write_text(
                json.dumps({"name": "chatfolio-app", "version": "0.1.0"}),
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

    def test_real_repo_passes_repo_only_verification(self) -> None:
        code, _out, err = _run_main(
            verifier, ["--repo-root", str(REPO_ROOT), "--repo-only"]
        )
        self.assertEqual(0, code, msg=err)

    def test_rejects_invalid_nsis_hooks_and_custom_language_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            src_tauri = root / "src-tauri"
            (src_tauri / "windows" / "languages").mkdir(parents=True, exist_ok=True)

            hooks_path = src_tauri / "windows" / "hooks.nsh"
            lang_cn_path = src_tauri / "windows" / "languages" / "SimpChinese.nsh"
            lang_en_path = src_tauri / "windows" / "languages" / "English.nsh"

            conf = {
                "productName": "ChatFolio",
                "version": "0.1.0",
                "bundle": {
                    "active": True,
                    "targets": "all",
                    "publisher": "ChatFolio",
                    "windows": {
                        "nsis": {
                            "installMode": "currentUser",
                            "languages": ["SimpChinese", "English"],
                            "installerHooks": "./windows/hooks.nsh",
                            "customLanguageFiles": {
                                "SimpChinese": "./windows/languages/SimpChinese.nsh",
                                "English": "./windows/languages/English.nsh",
                            },
                        }
                    },
                },
            }
            (src_tauri / "tauri.conf.json").write_text(json.dumps(conf), encoding="utf-8")

            # 1) 缺失 hooks.nsh / 语言文件被拦截
            code_missing, _o1, err_missing = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_missing)
            self.assertIn("nsis-asset", err_missing)

            # 写入合法完整内容作为基线
            real_hooks = (REPO_ROOT / "src-tauri" / "windows" / "hooks.nsh").read_bytes()
            real_cn = (REPO_ROOT / "src-tauri" / "windows" / "languages" / "SimpChinese.nsh").read_bytes()
            real_en = (REPO_ROOT / "src-tauri" / "windows" / "languages" / "English.nsh").read_bytes()
            hooks_path.write_bytes(real_hooks)
            lang_cn_path.write_bytes(real_cn)
            lang_en_path.write_bytes(real_en)

            code_ok, _o_ok, err_ok = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertEqual(0, code_ok, msg=err_ok)

            # 2) hooks.nsh 带 UTF-8 BOM 或缺少 $UpdateMode 保护被拦截
            hooks_path.write_bytes(b"\xef\xbb\xbf" + real_hooks)
            code_bom, _o2, err_bom = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_bom)
            self.assertIn("nsis-bom", err_bom)

            hooks_path.write_text(
                "!macro NSIS_HOOK_POSTUNINSTALL\n  RMDir /r \"$LOCALAPPDATA\\${PRODUCTNAME}\\workspace\"\n!macroend\n",
                encoding="utf-8",
            )
            code_no_guard, _o3, err_no_guard = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_no_guard)
            self.assertIn("nsis-hook", err_no_guard)
            hooks_path.write_bytes(real_hooks)

            # 3) 语言文件带 BOM、缺少 deleteAppData 或未在 languages 中声明被拦截
            lang_cn_path.write_bytes(b"\xef\xbb\xbf" + real_cn)
            code_lang_bom, _o4, err_lang_bom = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_lang_bom)
            self.assertIn("nsis-bom", err_lang_bom)

            lang_cn_lines = [
                line
                for line in real_cn.decode("utf-8").splitlines()
                if "deleteAppData" not in line
            ]
            lang_cn_path.write_text("\n".join(lang_cn_lines) + "\n", encoding="utf-8")
            code_lang_missing, _o5, err_lang_missing = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_lang_missing)
            self.assertIn("nsis-lang", err_lang_missing)
            self.assertIn("deleteAppData", err_lang_missing)
            lang_cn_path.write_bytes(real_cn)

            conf["bundle"]["windows"]["nsis"]["languages"] = ["SimpChinese"]
            (src_tauri / "tauri.conf.json").write_text(json.dumps(conf), encoding="utf-8")
            code_undeclared, _o6, err_undeclared = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_undeclared)
            self.assertIn("English", err_undeclared)

            # 4) 自定义 NSIS 模板存在 BOM、缺失升级直覆标记或不存在时被拦截
            conf["bundle"]["windows"]["nsis"]["languages"] = ["SimpChinese", "English"]
            conf["bundle"]["windows"]["nsis"]["template"] = "./windows/installer.nsi"
            (src_tauri / "tauri.conf.json").write_text(json.dumps(conf), encoding="utf-8")
            code_tmpl_missing, _o7, err_tmpl_missing = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_tmpl_missing)
            self.assertIn("nsis-asset", err_tmpl_missing)

            real_tmpl = (REPO_ROOT / "src-tauri" / "windows" / "installer.nsi").read_bytes()
            tmpl_path = src_tauri / "windows" / "installer.nsi"
            tmpl_path.write_bytes(b"\xef\xbb\xbf" + real_tmpl)
            code_tmpl_bom, _o8, err_tmpl_bom = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_tmpl_bom)
            self.assertIn("nsis-bom", err_tmpl_bom)

            tmpl_path.write_text(
                real_tmpl.decode("utf-8").replace('${If} $WixUninstallKey == ""', "; removed"),
                encoding="utf-8",
            )
            code_tmpl_guard, _o9, err_tmpl_guard = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only"]
            )
            self.assertNotEqual(0, code_tmpl_guard)
            self.assertIn("nsis-template", err_tmpl_guard)

    def test_rejects_privacy_files_real_wxid_zip_slip_and_hash_tampering(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")
            dist = _build_valid_dist(root, version="0.1.0", include_updater=True)

            # 1) Portable ZIP 中混入 .db 与真实 wxid
            zpath = dist / "ChatFolio-0.1.0-windows-x64-portable.zip"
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

            # 2) 篡改 SHA256SUMS.txt（仅翻转首行 64 位十六进制摘要的首字符，绝不触碰文件名）
            dist2 = _build_valid_dist(root, version="0.1.0", include_updater=True)
            sums = dist2 / "SHA256SUMS.txt"
            orig_lines = sums.read_text(encoding="utf-8").splitlines(keepends=True)
            self.assertTrue(orig_lines, "SHA256SUMS.txt 不应为空")
            first_hex = orig_lines[0][0]
            tampered_first = ("1" if first_hex.lower() == "0" else "0") + orig_lines[0][1:]
            orig_lines[0] = tampered_first
            sums.write_text("".join(orig_lines), encoding="utf-8")
            code2, _o2, err2 = _run_main(
                verifier, ["--repo-root", str(root), "--dist-dir", str(dist2)]
            )
            self.assertNotEqual(0, code2)
            self.assertIn("hash-mismatch", err2)

            # 3) Portable ZIP 包含符号链接成员
            dist3 = _build_valid_dist(root, version="0.1.0", include_updater=False)
            zpath3 = dist3 / "ChatFolio-0.1.0-windows-x64-portable.zip"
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
                "https://github.com/example/ChatFolio/releases/download/v0.1.0/chatfolio_0.1.0_x64-setup.exe"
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

            # 5) Lite Portable ZIP 不允许夹带 ffmpeg.exe，且 latest.json 不允许缺失或串轨 windows-x86_64-lite
            dist5 = _build_valid_dist(root, version="0.1.0", include_updater=True)
            lite_zpath = dist5 / "ChatFolio-0.1.0-windows-x64-lite-portable.zip"
            with zipfile.ZipFile(lite_zpath, "a") as zf:
                zf.writestr("ffmpeg.exe", b"unexpected-ffmpeg")
            latest5 = dist5 / "latest.json"
            latest5_obj = json.loads(latest5.read_text(encoding="utf-8"))
            latest5_obj["platforms"]["windows-x86_64-lite"] = latest5_obj["platforms"]["windows-x86_64"]
            latest5.write_text(json.dumps(latest5_obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            meta_gen.generate_sha256sums(dist5)
            code5, _o5, err5 = _run_main(
                verifier,
                ["--repo-root", str(root), "--dist-dir", str(dist5), "--require-updater"],
            )
            self.assertNotEqual(0, code5)
            self.assertIn("unexpected-lite-ffmpeg", err5)
            self.assertIn("cross-track", err5)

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

    def test_bundle_metadata_unsigned_and_signed_verification(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _create_minimal_repo(root, version="0.1.0")

            # 1) --print-version 输出一致的四方版本号
            code_pv, out_pv, err_pv = _run_main(
                verifier, ["--repo-root", str(root), "--repo-only", "--print-version"]
            )
            self.assertEqual(0, code_pv, msg=err_pv)
            self.assertEqual("0.1.0", out_pv.strip())

            # 2) unsigned 产物：禁止放在 dist_dir 内部；允许 rc/dry_run 核验，拒绝 --require-signed
            unsigned_root = root / "unsigned"
            _create_minimal_repo(unsigned_root, version="0.1.0")
            dist_unsigned = _build_valid_dist(unsigned_root, version="0.1.0", include_updater=False)
            code_inside, _o, err_inside = _run_main(
                meta_gen,
                [
                    "--dist-dir",
                    str(dist_unsigned),
                    "--bundle-metadata",
                    str(dist_unsigned / "bundle-metadata.json"),
                    "--bundle-version",
                    "0.1.0",
                    "--commit-sha",
                    SYNTHETIC_SHA_A,
                ],
            )
            self.assertNotEqual(0, code_inside)
            self.assertIn("目录之外", err_inside)

            meta_unsigned = root / "unsigned" / "bundle-metadata.json"
            code_gen, _o, err_gen = _run_main(
                meta_gen,
                [
                    "--dist-dir",
                    str(dist_unsigned),
                    "--bundle-metadata",
                    str(meta_unsigned),
                    "--bundle-version",
                    "0.1.0",
                    "--commit-sha",
                    SYNTHETIC_SHA_A,
                    "--source-event",
                    "workflow_dispatch",
                    "--source-ref",
                    "refs/heads/main",
                    "--workflow-run-id",
                    "10001",
                ],
            )
            self.assertEqual(0, code_gen, msg=err_gen)
            meta_obj = json.loads(meta_unsigned.read_text(encoding="utf-8"))
            self.assertFalse(meta_obj["signed"])
            self.assertEqual("unsigned", meta_obj["signature_status"])

            # 预发布/dry_run 核验通过
            code_rc, _o, err_rc = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root / "unsigned"),
                    "--dist-dir",
                    str(dist_unsigned),
                    "--bundle-metadata",
                    str(meta_unsigned),
                    "--expected-sha",
                    SYNTHETIC_SHA_A,
                    "--tag",
                    "v0.1.0-rc.1",
                    "--allow-prerelease-tag",
                ],
            )
            self.assertEqual(0, code_rc, msg=err_rc)

            # 正式发布 (--require-signed) 拦截 unsigned
            code_req_signed, _o, err_req_signed = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root / "unsigned"),
                    "--dist-dir",
                    str(dist_unsigned),
                    "--bundle-metadata",
                    str(meta_unsigned),
                    "--expected-sha",
                    SYNTHETIC_SHA_A,
                    "--tag",
                    "v0.1.0",
                    "--require-updater",
                    "--require-signed",
                ],
            )
            self.assertNotEqual(0, code_req_signed)
            self.assertIn("unsigned-forbidden", err_req_signed)

            # SHA 不匹配拦截
            code_sha, _o, err_sha = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(root / "unsigned"),
                    "--dist-dir",
                    str(dist_unsigned),
                    "--bundle-metadata",
                    str(meta_unsigned),
                    "--expected-sha",
                    SYNTHETIC_SHA_B,
                ],
            )
            self.assertNotEqual(0, code_sha)
            self.assertIn("sha-mismatch", err_sha)

            # 3) signed 产物通过全量强制核验
            signed_root = root / "signed"
            _create_minimal_repo(signed_root, version="0.1.0")
            dist_signed = _build_valid_dist(signed_root, version="0.1.0", include_updater=True)
            meta_signed = signed_root / "bundle-metadata.json"
            code_gen_s, _o, err_gen_s = _run_main(
                meta_gen,
                [
                    "--dist-dir",
                    str(dist_signed),
                    "--nsis-exe",
                    str(dist_signed / "ChatFolio_0.1.0_x64-setup.exe"),
                    "--sig-file",
                    str(dist_signed / "ChatFolio_0.1.0_x64-setup.exe.sig"),
                    "--lite-nsis-exe",
                    str(dist_signed / "ChatFolio_0.1.0_x64-lite-setup.exe"),
                    "--lite-sig-file",
                    str(dist_signed / "ChatFolio_0.1.0_x64-lite-setup.exe.sig"),
                    "--version",
                    "0.1.0",
                    "--download-base-url",
                    "https://github.com/example/ChatFolio/releases/download/v0.1.0",
                    "--require-updater",
                    "--require-lite-updater",
                    "--bundle-metadata",
                    str(meta_signed),
                    "--commit-sha",
                    SYNTHETIC_SHA_A,
                    "--signed",
                ],
            )
            self.assertEqual(0, code_gen_s, msg=err_gen_s)
            code_ok_s, _o, err_ok_s = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(signed_root),
                    "--dist-dir",
                    str(dist_signed),
                    "--bundle-metadata",
                    str(meta_signed),
                    "--expected-sha",
                    SYNTHETIC_SHA_A,
                    "--tag",
                    "v0.1.0",
                    "--require-updater",
                    "--require-signed",
                ],
            )
            self.assertEqual(0, code_ok_s, msg=err_ok_s)

            # 篡改 SHA256SUMS 摘要被元数据拦截
            tampered_obj = json.loads(meta_signed.read_text(encoding="utf-8"))
            tampered_obj["dist_sha256sums_sha256"] = "0" * 64
            meta_signed.write_text(json.dumps(tampered_obj), encoding="utf-8")
            code_tamper, _o, err_tamper = _run_main(
                verifier,
                [
                    "--repo-root",
                    str(signed_root),
                    "--dist-dir",
                    str(dist_signed),
                    "--bundle-metadata",
                    str(meta_signed),
                    "--require-signed",
                ],
            )
            self.assertNotEqual(0, code_tamper)
            self.assertIn("metadata-hash-mismatch", err_tamper)


class WaitCiBundleTests(unittest.TestCase):
    def test_selects_successful_push_run_ignoring_pull_request(self) -> None:
        responses = {
            f"repos/o/r/actions/workflows/ci.yml/runs?head_sha={SYNTHETIC_SHA_A}&per_page=20": {
                "workflow_runs": [
                    {"id": 10, "event": "pull_request", "head_sha": SYNTHETIC_SHA_A, "status": "completed", "conclusion": "success", "run_number": 99},
                    {"id": 11, "event": "workflow_dispatch", "head_sha": SYNTHETIC_SHA_A, "status": "completed", "conclusion": "success", "run_number": 50},
                    {"id": 12, "event": "push", "head_sha": SYNTHETIC_SHA_A, "status": "completed", "conclusion": "success", "run_number": 51, "html_url": "https://github.com/o/r/actions/runs/12"},
                ]
            },
            "repos/o/r/actions/runs/12/jobs?per_page=100": {
                "jobs": [
                    {"name": "openspec-and-policy", "status": "completed", "conclusion": "success"},
                    {"name": "rust-windows", "status": "completed", "conclusion": "success"},
                    {"name": "bundle-windows", "status": "completed", "conclusion": "success"},
                ]
            },
            "repos/o/r/actions/runs/12/artifacts?per_page=100": {
                "artifacts": [
                    {"id": 777, "name": f"chatfolio-windows-{SYNTHETIC_SHA_A}", "expired": False}
                ]
            },
        }
        match = ci_waiter.wait_for_ci_bundle(
            repo="o/r",
            sha=SYNTHETIC_SHA_A,
            artifact_name=f"chatfolio-windows-{SYNTHETIC_SHA_A}",
            api_get=lambda ep: responses[ep],
            log_fn=lambda _msg: None,
        )
        self.assertEqual(12, match.run_id)
        self.assertEqual(777, match.artifact_id)
        self.assertEqual("push", match.event)

    def test_polls_until_both_jobs_succeed(self) -> None:
        clock = [0.0]
        call_count = [0]

        def fake_monotonic() -> float:
            return clock[0]

        def fake_sleep(sec: float) -> None:
            clock[0] += sec

        def fake_api(endpoint: str) -> dict[str, object]:
            if "/runs?" in endpoint:
                call_count[0] += 1
                state = "in_progress" if call_count[0] == 1 else "completed"
                return {
                    "workflow_runs": [
                        {"id": 21, "event": "push", "head_sha": SYNTHETIC_SHA_A, "status": state, "conclusion": "success" if state == "completed" else "", "run_number": 5}
                    ]
                }
            if "/jobs" in endpoint:
                bundle_status = "in_progress" if call_count[0] == 1 else "completed"
                return {
                    "jobs": [
                        {"name": "rust-windows", "status": "completed", "conclusion": "success"},
                        {"name": "bundle-windows", "status": bundle_status, "conclusion": "success" if bundle_status == "completed" else ""},
                    ]
                }
            return {
                "artifacts": [{"id": 888, "name": f"chatfolio-windows-{SYNTHETIC_SHA_A}", "expired": False}]
            }

        match = ci_waiter.wait_for_ci_bundle(
            repo="o/r",
            sha=SYNTHETIC_SHA_A,
            artifact_name=f"chatfolio-windows-{SYNTHETIC_SHA_A}",
            timeout_seconds=120,
            poll_interval=15,
            api_get=fake_api,
            sleep_fn=fake_sleep,
            monotonic_fn=fake_monotonic,
            log_fn=lambda _msg: None,
        )
        self.assertEqual(21, match.run_id)
        self.assertEqual(2, call_count[0])

    def test_fails_fast_on_job_failure_or_permission_denied(self) -> None:
        failed_responses = {
            f"repos/o/r/actions/workflows/ci.yml/runs?head_sha={SYNTHETIC_SHA_A}&per_page=20": {
                "workflow_runs": [
                    {"id": 31, "event": "push", "head_sha": SYNTHETIC_SHA_A, "status": "completed", "conclusion": "failure", "run_number": 1}
                ]
            },
            "repos/o/r/actions/runs/31/jobs?per_page=100": {
                "jobs": [
                    {"name": "rust-windows", "status": "completed", "conclusion": "success"},
                    {"name": "bundle-windows", "status": "completed", "conclusion": "failure"},
                ]
            },
        }
        with self.assertRaises(ci_waiter.CiWaitError):
            ci_waiter.wait_for_ci_bundle(
                repo="o/r",
                sha=SYNTHETIC_SHA_A,
                artifact_name=f"chatfolio-windows-{SYNTHETIC_SHA_A}",
                api_get=lambda ep: failed_responses[ep],
                log_fn=lambda _msg: None,
            )

        def denied(_ep: str) -> dict[str, object]:
            raise ci_waiter.CiWaitPermissionError("HTTP 403 Forbidden")

        with self.assertRaises(ci_waiter.CiWaitPermissionError):
            ci_waiter.wait_for_ci_bundle(
                repo="o/r",
                sha=SYNTHETIC_SHA_A,
                artifact_name=f"chatfolio-windows-{SYNTHETIC_SHA_A}",
                api_get=denied,
                log_fn=lambda _msg: None,
            )


class WorkflowStructureTests(unittest.TestCase):
    def test_ci_and_release_workflows_enforce_split_pipeline_and_gates(self) -> None:
        ci_text = (REPO_ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        rel_text = (REPO_ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")

        # ci.yml: 加速项 + 并行 bundle-windows + 仅 main push 注入签名 + artifact 保留 30 天
        for required in (
            "bundle-windows:",
            "rust-windows:",
            "samypr100/setup-dev-drive@v4",
            "CARGO_INCREMENTAL: \"0\"",
            "CARGO_PROFILE_DEV_DEBUG: \"line-tables-only\"",
            "Set-MpPreference -DisableRealtimeMonitoring $true",
            "Swatinem/rust-cache@v2",
            "prefix-key: v2-rust",
            "shared-key: windows-test",
            "shared-key: windows-release",
            "run_bundle:",
            "cargo nextest run --workspace",
            "fetch_ffmpeg.py --verify-lgpl",
            "npx tauri build --bundles nsis",
            "CHATFOLIO_BUILD_FLAVOR",
            "--flavor lite",
            "--lite-nsis-exe",
            "-lite-setup.exe",
            "-lite-portable.zip",
            "generate_release_notes.py",
            "--notes-file",
            "docs/release-notes/",
            "retention-days: 30",
            "chatfolio-windows-${{ github.sha }}",
            "github.event_name == 'push' && github.ref == 'refs/heads/main'",
        ):
            self.assertIn(required, ci_text, msg=f"ci.yml 缺少关键配置：{required}")

        # bundle-windows 仅可依赖轻量的 changes 分流作业，严禁依赖 rust-windows，也不得在 pull_request 运行
        bundle_section = ci_text.split("  bundle-windows:", 1)[1]
        self.assertIn("needs: changes", bundle_section)
        self.assertNotIn("rust-windows", bundle_section)
        self.assertNotIn("pull_request", bundle_section)
        self.assertIn('RUSTFLAGS: "-C linker=lld-link"', bundle_section)
        self.assertNotIn("hashFiles('Cargo.toml')", ci_text)

        # release.yml: Ubuntu runner、actions:read、仅等 CI + 下载 + 复验 + 自动生成说明与发布
        for required in (
            "runs-on: ubuntu-latest",
            "actions: read",
            "contents: write",
            "fetch-depth: 0",
            "dry_run:",
            "release_tag:",
            "prerelease:",
            "draft:",
            "wait_ci_bundle.py",
            "actions/download-artifact@v8",
            "run-id: ${{ steps.wait_ci.outputs.ci_run_id }}",
            "verify_release_bundle.py",
            "--require-signed --require-updater",
            "generate_release_notes.py",
            "--notes-file",
            "--draft=false",
            "chatfolio-windows-${{ github.sha }}",
        ):
            self.assertIn(required, rel_text, msg=f"release.yml 缺少关键配置：{required}")

        for forbidden in ("tauri build", "cargo clippy", "cargo test", "fetch_ffmpeg.py"):
            self.assertNotIn(forbidden, rel_text, msg=f"release.yml 不应包含编译或 FFmpeg 拉取步骤：{forbidden}")


class GenerateReleaseNotesTests(unittest.TestCase):
    def test_prefers_manual_notes_and_appends_standard_sections(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            notes_dir = root / "docs" / "release-notes"
            notes_dir.mkdir(parents=True, exist_ok=True)
            (notes_dir / "v0.1.0.md").write_text(
                "# ChatFolio v0.1.0\n\n## 核心功能\n\n- 支持 [本地浏览](docs/architecture.md) 与归档。\n",
                encoding="utf-8",
            )
            out_md = root / "out" / "release.md"
            out_summary = root / "out" / "updater.txt"

            code, _, err = _run_main(
                notes_gen,
                [
                    "--tag",
                    "v0.1.0",
                    "--repo",
                    "shixiaogaoya/ChatFolio",
                    "--repo-root",
                    str(root),
                    "--notes-dir",
                    str(notes_dir),
                    "--prev-tag",
                    "v0.1.0-rc.2",
                    "--signature-status",
                    "signed",
                    "--out",
                    str(out_md),
                    "--updater-notes-out",
                    str(out_summary),
                ],
            )
            self.assertEqual(code, 0, msg=err)
            md_text = out_md.read_text(encoding="utf-8")
            self.assertIn("## 核心功能", md_text)
            self.assertNotIn("# ChatFolio v0.1.0\n", md_text)
            self.assertNotIn("下载、校验与许可说明", md_text)
            self.assertNotIn("<details>", md_text)
            self.assertIn("https://github.com/shixiaogaoya/ChatFolio/compare/v0.1.0-rc.2...v0.1.0", md_text)

            summary_text = out_summary.read_text(encoding="utf-8").strip()
            self.assertIn("ChatFolio v0.1.0 更新内容：", summary_text)
            self.assertIn("支持 本地浏览 与归档。", summary_text)
            self.assertNotIn("docs/architecture.md", summary_text)
            self.assertLessEqual(len(summary_text), notes_gen.DEFAULT_MAX_UPDATER_CHARS)

    def test_auto_groups_commits_and_filters_noise_when_manual_notes_missing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commits_file = root / "commits.txt"
            commits_file.write_text(
                "\n".join(
                    [
                        "1111111\tMerge branch 'origin/main'",
                        "2222222\t[ImgBot] Optimize images",
                        "3333333\tfeat(viewer): 新增图片灯箱缩放",
                        "4444444\tfix(export): 修复时间区间过滤",
                        "5555555\tperf(ci): 精简加密依赖优化",
                        "6666666\tdocs(readme): 更新使用说明",
                    ]
                ),
                encoding="utf-8",
            )
            out_md = root / "release.md"
            code, _, err = _run_main(
                notes_gen,
                [
                    "--tag",
                    "v0.2.0-rc.1",
                    "--repo",
                    "shixiaogaoya/ChatFolio",
                    "--repo-root",
                    str(root),
                    "--commits-file",
                    str(commits_file),
                    "--prerelease",
                    "--signature-status",
                    "unsigned",
                    "--out",
                    str(out_md),
                ],
            )
            self.assertEqual(code, 0, msg=err)
            md_text = out_md.read_text(encoding="utf-8")
            self.assertIn("预发布体验版本", md_text)
            self.assertIn("签名状态：`unsigned`", md_text)
            self.assertIn("### ✨ 新功能", md_text)
            self.assertIn("### 🐛 问题修复", md_text)
            self.assertIn("### ⚡ 性能与优化", md_text)
            self.assertIn("### 📝 文档与工程", md_text)
            self.assertNotIn("Merge branch", md_text)
            self.assertNotIn("ImgBot", md_text)

    def test_rejects_private_key_or_real_wxid_in_notes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            notes_dir = root / "docs" / "release-notes"
            notes_dir.mkdir(parents=True, exist_ok=True)
            (notes_dir / "v0.1.0.md").write_text(
                "测试泄露 wxid_k9m2p4q8r1s5\n",
                encoding="utf-8",
            )
            out_md = root / "release.md"
            code, _, err = _run_main(
                notes_gen,
                [
                    "--tag",
                    "v0.1.0",
                    "--repo",
                    "shixiaogaoya/ChatFolio",
                    "--repo-root",
                    str(root),
                    "--notes-dir",
                    str(notes_dir),
                    "--out",
                    str(out_md),
                ],
            )
            self.assertNotEqual(code, 0)
            self.assertIn("wxid", err)
            self.assertFalse(out_md.exists())


if __name__ == "__main__":
    unittest.main()
