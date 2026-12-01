#!/usr/bin/env python3
"""scripts/ci/fetch_ffmpeg.py 的纯离线单元测试（不发起任何真实网络请求）。"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))

import fetch_ffmpeg as fetcher  # noqa: E402


REAL_MANIFEST_PATH = Path(__file__).resolve().parent / "ffmpeg-manifest.json"


def _build_mock_ffmpeg_script(
    *,
    buildconf: str,
    decoders: str,
    encoders: str,
) -> tuple[str, bytes]:
    """根据当前操作系统构造可被 subprocess 直接执行的轻量 mock FFmpeg 脚本。"""
    if os.name == "nt":
        def _cmd_echo_lines(text: str) -> list[str]:
            lines: list[str] = []
            for raw in text.splitlines():
                escaped = (
                    raw.replace("^", "^^")
                    .replace("&", "^&")
                    .replace("<", "^<")
                    .replace(">", "^>")
                    .replace("|", "^|")
                    .replace("(", "^(")
                    .replace(")", "^)")
                )
                lines.append(f"echo {escaped}")
            return lines

        parts = [
            "@echo off",
            'if "%~1"=="-buildconf" goto :buildconf',
            'if "%~1"=="-decoders" goto :decoders',
            'if "%~1"=="-encoders" goto :encoders',
            "exit /b 2",
            ":buildconf",
            *_cmd_echo_lines(buildconf),
            "exit /b 0",
            ":decoders",
            *_cmd_echo_lines(decoders),
            "exit /b 0",
            ":encoders",
            *_cmd_echo_lines(encoders),
            "exit /b 0",
        ]
        return ".cmd", ("\r\n".join(parts) + "\r\n").encode("ascii")

    script = (
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  -buildconf)\n"
        f"    cat <<'EOF'\n{buildconf}\nEOF\n"
        "    exit 0\n"
        "    ;;\n"
        "  -decoders)\n"
        f"    cat <<'EOF'\n{decoders}\nEOF\n"
        "    exit 0\n"
        "    ;;\n"
        "  -encoders)\n"
        f"    cat <<'EOF'\n{encoders}\nEOF\n"
        "    exit 0\n"
        "    ;;\n"
        "  *)\n"
        "    exit 2\n"
        "    ;;\n"
        "esac\n"
    )
    return ".sh", script.encode("utf-8")


VALID_LGPL_BUILDCONF = (
    "  configuration:\n"
    "    --prefix=/ffbuild/prefix\n"
    "    --pkg-config-flags=--static\n"
    "    --enable-version3\n"
    "    --disable-gpl\n"
    "    --disable-nonfree\n"
)

VALID_DECODERS = (
    "Decoders:\n"
    " VFS..D h264                 H.264 / AVC\n"
    " VFS..D hevc                 HEVC (High Efficiency Video Coding)\n"
)

VALID_ENCODERS = (
    "Encoders:\n"
    " V....D mjpeg                MJPEG (Motion JPEG)\n"
    " V....D png                  PNG (Portable Network Graphics) image\n"
    " V....D gif                  GIF (Graphics Interchange Format)\n"
)


def _create_zip(zip_path: Path, entries: dict[str, bytes]) -> str:
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, payload in entries.items():
            zf.writestr(name, payload)
    return hashlib.sha256(zip_path.read_bytes()).hexdigest()


def _base_manifest(archive_sha256: str, binary_sha256: str = "") -> dict[str, object]:
    return {
        "schema_version": 1,
        "version": "n8.1.3-27-g8dca1586f4",
        "license": "LGPL-2.1-or-later",
        "source_repo": "FFmpeg-Builds/FFmpeg-Builds",
        "release_tag": "autobuild-2026-10-31-12-59",
        "asset_name": "ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-8.1.zip",
        "download_url": (
            "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"
            "autobuild-2026-10-31-12-59/ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-8.1.zip"
        ),
        "archive_sha256": archive_sha256,
        "binary_member_suffix": "bin/ffmpeg.exe",
        "binary_sha256": binary_sha256,
        "target_triple": "x86_64-pc-windows-msvc",
        "output_rel_path": "src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe",
    }


def _run_cli(argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = fetcher.main(argv)
    return code, stdout.getvalue(), stderr.getvalue()


class RealManifestTests(unittest.TestCase):
    """校验仓库中真实的 scripts/ci/ffmpeg-manifest.json。"""

    def test_real_manifest_passes_verify_manifest_cli(self) -> None:
        code, stdout, stderr = _run_cli(
            ["--manifest", str(REAL_MANIFEST_PATH), "--verify-manifest"]
        )
        self.assertEqual(0, code, msg=stderr)
        self.assertIn("FFmpeg manifest OK", stdout)
        self.assertIn("autobuild-2026-10-31-12-59", stdout)


class ManifestValidationTests(unittest.TestCase):
    """校验 --verify-manifest 对非法字段、滚动 tag、非 HTTPS 与 GPL/shared 的拦截。"""

    def test_rejects_latest_tag_and_latest_url(self) -> None:
        raw = _base_manifest("a" * 63 + "b")
        raw["release_tag"] = "latest"
        raw["download_url"] = (
            "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"
            "latest/ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-8.1.zip"
        )
        with self.assertRaises(fetcher.FfmpegFetchError) as ctx:
            fetcher.validate_manifest_dict(raw)
        self.assertIn("latest", str(ctx.exception))

    def test_rejects_non_https_url(self) -> None:
        raw = _base_manifest("a" * 63 + "b")
        raw["download_url"] = str(raw["download_url"]).replace("https://", "http://")
        with self.assertRaises(fetcher.FfmpegFetchError) as ctx:
            fetcher.validate_manifest_dict(raw)
        self.assertIn("https://", str(ctx.exception))

    def test_rejects_invalid_sha256_and_all_zero_placeholder(self) -> None:
        for bad_hash in ("not-hex", "1234", "0" * 64):
            raw = _base_manifest(bad_hash)
            with self.assertRaises(fetcher.FfmpegFetchError):
                fetcher.validate_manifest_dict(raw)

    def test_rejects_gpl_license_or_gpl_or_shared_asset(self) -> None:
        raw_gpl_lic = _base_manifest("a" * 63 + "b")
        raw_gpl_lic["license"] = "GPL-3.0-or-later"
        with self.assertRaises(fetcher.FfmpegFetchError):
            fetcher.validate_manifest_dict(raw_gpl_lic)

        raw_gpl_asset = _base_manifest("a" * 63 + "b")
        raw_gpl_asset["asset_name"] = "ffmpeg-n8.1.3-27-g8dca1586f4-win64-gpl-8.1.zip"
        raw_gpl_asset["download_url"] = (
            "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"
            "autobuild-2026-10-31-12-59/ffmpeg-n8.1.3-27-g8dca1586f4-win64-gpl-8.1.zip"
        )
        with self.assertRaises(fetcher.FfmpegFetchError):
            fetcher.validate_manifest_dict(raw_gpl_asset)

        raw_shared = _base_manifest("a" * 63 + "b")
        raw_shared["asset_name"] = "ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-shared-8.1.zip"
        raw_shared["download_url"] = (
            "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"
            "autobuild-2026-10-31-12-59/ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-shared-8.1.zip"
        )
        with self.assertRaises(fetcher.FfmpegFetchError):
            fetcher.validate_manifest_dict(raw_shared)


class ExtractAndIntegrityTests(unittest.TestCase):
    """测试合成 ZIP 提取、SHA-256 校验、篡改拦截、zip-slip 防护与 --skip-download-if-valid。"""

    def test_valid_local_archive_extract_verify_lgpl_and_notice(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ext, payload = _build_mock_ffmpeg_script(
                buildconf=VALID_LGPL_BUILDCONF,
                decoders=VALID_DECODERS,
                encoders=VALID_ENCODERS,
            )
            archive_path = root / "synthetic-lgpl.zip"
            archive_sha = _create_zip(
                archive_path,
                {
                    "ffmpeg-n8.1.3-win64-lgpl/LICENSE.txt": b"LGPL-2.1\n",
                    "ffmpeg-n8.1.3-win64-lgpl/bin/ffmpeg.exe": payload,
                },
            )
            binary_sha = hashlib.sha256(payload).hexdigest()
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(_base_manifest(archive_sha, binary_sha)),
                encoding="utf-8",
            )
            output_path = root / "out" / f"ffmpeg-x86_64-pc-windows-msvc{ext}"

            code, stdout, stderr = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                ]
            )
            self.assertEqual(0, code, msg=stderr)
            self.assertIn("FFmpeg sidecar ready", stdout)
            self.assertTrue(output_path.is_file())
            self.assertEqual(payload, output_path.read_bytes())

            notice_path = output_path.parent / fetcher.NOTICE_FILENAME
            self.assertTrue(notice_path.is_file())
            notice_text = notice_path.read_text(encoding="utf-8")
            self.assertIn("License: LGPL-2.1-or-later", notice_text)
            self.assertIn(f"Archive SHA-256: {archive_sha}", notice_text)
            self.assertIn(f"Binary SHA-256: {binary_sha}", notice_text)

            # 无残留临时文件
            leftovers = [p.name for p in output_path.parent.iterdir() if p.name.startswith(".ffmpeg-")]
            self.assertEqual([], leftovers)

            # --skip-download-if-valid 在不传 --local-archive 时直接复用已验证输出（不联网）
            code2, stdout2, stderr2 = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                    "--skip-download-if-valid",
                ]
            )
            self.assertEqual(0, code2, msg=stderr2)
            self.assertIn("FFmpeg sidecar ready", stdout2)

    def test_rejects_tampered_archive_sha256_without_writing_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive_path = root / "tampered.zip"
            _create_zip(archive_path, {"pkg/bin/ffmpeg.exe": b"fake-binary"})
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(_base_manifest("1" * 63 + "2")),
                encoding="utf-8",
            )
            output_path = root / "out" / "ffmpeg.exe"

            code, _stdout, stderr = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                ]
            )
            self.assertNotEqual(0, code)
            self.assertIn("SHA-256 校验失败", stderr)
            self.assertFalse(output_path.exists())

    def test_rejects_tampered_binary_sha256_and_cleans_staging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive_path = root / "ok-zip-bad-bin.zip"
            archive_sha = _create_zip(archive_path, {"pkg/bin/ffmpeg.exe": b"actual-bin"})
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(_base_manifest(archive_sha, "f" * 63 + "0")),
                encoding="utf-8",
            )
            output_path = root / "out" / "ffmpeg.exe"

            code, _stdout, stderr = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                ]
            )
            self.assertNotEqual(0, code)
            self.assertIn("二进制 SHA-256 校验失败", stderr)
            self.assertFalse(output_path.exists())
            self.assertEqual([], list(output_path.parent.iterdir()))

    def test_blocks_zip_slip_traversal_and_symlink_members(self) -> None:
        malicious_cases = [
            "../evil.txt",
            "pkg/../../evil.txt",
            "/etc/passwd",
            "C:/Windows/evil.exe",
        ]
        for bad_entry in malicious_cases:
            with self.subTest(bad_entry=bad_entry), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                archive_path = root / "zipslip.zip"
                archive_sha = _create_zip(
                    archive_path,
                    {
                        bad_entry: b"pwned",
                        "pkg/bin/ffmpeg.exe": b"dummy",
                    },
                )
                manifest = fetcher.validate_manifest_dict(_base_manifest(archive_sha))
                output_path = root / "out" / "ffmpeg.exe"
                with self.assertRaises(fetcher.FfmpegFetchError) as ctx:
                    fetcher.fetch_and_install_ffmpeg(
                        manifest, output_path, local_archive=archive_path
                    )
                self.assertIn("zip-slip", str(ctx.exception))
                self.assertFalse(output_path.exists())

        # POSIX 符号链接成员拦截
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive_path = root / "symlink.zip"
            with zipfile.ZipFile(archive_path, "w") as zf:
                sym = zipfile.ZipInfo("pkg/bin/link")
                sym.create_system = 3
                sym.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(sym, "/etc/passwd")
                zf.writestr("pkg/bin/ffmpeg.exe", b"dummy")
            archive_sha = hashlib.sha256(archive_path.read_bytes()).hexdigest()
            manifest = fetcher.validate_manifest_dict(_base_manifest(archive_sha))
            output_path = root / "out" / "ffmpeg.exe"
            with self.assertRaises(fetcher.FfmpegFetchError) as ctx:
                fetcher.fetch_and_install_ffmpeg(
                    manifest, output_path, local_archive=archive_path
                )
            self.assertIn("符号链接", str(ctx.exception))
            self.assertFalse(output_path.exists())


class LgplVerificationTests(unittest.TestCase):
    """测试 --verify-lgpl 拦截 GPL/nonfree 或缺失编解码器，且不覆盖既有输出。"""

    def _run_verify_case(
        self,
        *,
        buildconf: str,
        decoders: str,
        encoders: str,
    ) -> tuple[int, str, bool]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ext, payload = _build_mock_ffmpeg_script(
                buildconf=buildconf,
                decoders=decoders,
                encoders=encoders,
            )
            archive_path = root / "case.zip"
            archive_sha = _create_zip(archive_path, {"pkg/bin/ffmpeg.exe": payload})
            manifest_path = root / "manifest.json"
            manifest_path.write_text(json.dumps(_base_manifest(archive_sha)), encoding="utf-8")
            output_path = root / "out" / f"ffmpeg{ext}"

            code, _stdout, stderr = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                ]
            )
            leftovers = [p.name for p in output_path.parent.iterdir() if p.name.startswith(".ffmpeg-")]
            self.assertEqual([], leftovers)
            return code, stderr, output_path.exists()

    def test_rejects_enable_gpl(self) -> None:
        code, stderr, exists = self._run_verify_case(
            buildconf="  --enable-gpl\n  --enable-version3\n",
            decoders=VALID_DECODERS,
            encoders=VALID_ENCODERS,
        )
        self.assertNotEqual(0, code)
        self.assertIn("--enable-gpl", stderr)
        self.assertFalse(exists)

    def test_rejects_enable_nonfree(self) -> None:
        code, stderr, exists = self._run_verify_case(
            buildconf="  --enable-nonfree\n  --disable-gpl\n",
            decoders=VALID_DECODERS,
            encoders=VALID_ENCODERS,
        )
        self.assertNotEqual(0, code)
        self.assertIn("--enable-nonfree", stderr)
        self.assertFalse(exists)

    def test_rejects_missing_hevc_decoder(self) -> None:
        code, stderr, exists = self._run_verify_case(
            buildconf=VALID_LGPL_BUILDCONF,
            decoders="Decoders:\n VFS..D h264                 H.264 / AVC\n",
            encoders=VALID_ENCODERS,
        )
        self.assertNotEqual(0, code)
        self.assertIn("hevc", stderr)
        self.assertFalse(exists)

    def test_rejects_missing_mjpeg_or_png_encoder(self) -> None:
        code, stderr, exists = self._run_verify_case(
            buildconf=VALID_LGPL_BUILDCONF,
            decoders=VALID_DECODERS,
            encoders=(
                "Encoders:\n"
                " V....D mjpeg                MJPEG\n"
                " V....D gif                  GIF\n"
            ),
        )
        self.assertNotEqual(0, code)
        self.assertIn("png", stderr)
        self.assertFalse(exists)

    def test_rejects_missing_gif_encoder(self) -> None:
        code, stderr, exists = self._run_verify_case(
            buildconf=VALID_LGPL_BUILDCONF,
            decoders=VALID_DECODERS,
            encoders=(
                "Encoders:\n"
                " V....D mjpeg                MJPEG\n"
                " V....D png                  PNG\n"
            ),
        )
        self.assertNotEqual(0, code)
        self.assertIn("gif", stderr)
        self.assertFalse(exists)

    def test_failed_lgpl_verification_preserves_existing_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ext, gpl_payload = _build_mock_ffmpeg_script(
                buildconf="  --enable-gpl\n",
                decoders=VALID_DECODERS,
                encoders=VALID_ENCODERS,
            )
            archive_path = root / "gpl.zip"
            archive_sha = _create_zip(archive_path, {"pkg/bin/ffmpeg.exe": gpl_payload})
            manifest_path = root / "manifest.json"
            manifest_path.write_text(json.dumps(_base_manifest(archive_sha)), encoding="utf-8")

            output_path = root / "out" / f"ffmpeg{ext}"
            output_path.parent.mkdir(parents=True, exist_ok=True)
            output_path.write_bytes(b"existing-good-binary")

            code, _stdout, stderr = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                ]
            )
            self.assertNotEqual(0, code)
            self.assertIn("--enable-gpl", stderr)
            self.assertEqual(b"existing-good-binary", output_path.read_bytes())

    def test_skip_download_if_valid_with_empty_binary_sha256_respects_notice(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ext, payload = _build_mock_ffmpeg_script(
                buildconf=VALID_LGPL_BUILDCONF,
                decoders=VALID_DECODERS,
                encoders=VALID_ENCODERS,
            )
            archive_path = root / "lgpl.zip"
            archive_sha = _create_zip(archive_path, {"pkg/bin/ffmpeg.exe": payload})
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(_base_manifest(archive_sha, binary_sha256="")),
                encoding="utf-8",
            )
            output_path = root / "out" / f"ffmpeg{ext}"

            code1, _out1, err1 = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--local-archive",
                    str(archive_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                ]
            )
            self.assertEqual(0, code1, msg=err1)

            # 无 --local-archive 且 binary_sha256=""，依赖 notice 匹配可直接跳过下载
            code2, _out2, err2 = _run_cli(
                [
                    "--manifest",
                    str(manifest_path),
                    "--output",
                    str(output_path),
                    "--verify-lgpl",
                    "--skip-download-if-valid",
                ]
            )
            self.assertEqual(0, code2, msg=err2)


if __name__ == "__main__":
    unittest.main()
