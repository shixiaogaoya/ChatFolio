#!/usr/bin/env python3
"""组装 Windows 免安装便携版（Portable ZIP）发布包。

仅依赖 Python 3 标准库：
- 组装根目录必需文件：
  `ChatFolio.exe`、`ffmpeg.exe`、`.chatfolio-portable`、`LICENSE`、
  `THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt`。
- 拒绝符号链接源文件、空文件、隐私扩展名/目录及文本中的真实 wxid / 私钥泄露。
- 通过临时文件写入并原子替换目标 ZIP，任意失败立即清理临时文件。
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import secrets
import sys
from typing import Sequence
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_redlines as redlines  # noqa: E402


PORTABLE_MARKER_NAME = ".chatfolio-portable"
PORTABLE_README_NAME = "README-PORTABLE.txt"
FFMPEG_NOTICE_NAME = "THIRD_PARTY_FFMPEG_LGPL.txt"

FORBIDDEN_ARCHIVE_NAMES = frozenset({
    "config.json",
    "manifest.json",
    "fts.db",
    "vault.dpapi",
    "xwechat_files",
    "kvcomm",
    "db_storage",
})


class PortableBuildError(RuntimeError):
    """Portable ZIP 组装过程中的受控错误。"""


def _default_repo_root() -> Path:
    cwd = Path.cwd()
    if (cwd / "Cargo.toml").is_file() and (cwd / "scripts" / "ci").is_dir():
        return cwd
    return Path(__file__).resolve().parents[2]


def _validate_regular_non_empty_file(path: Path, label: str) -> Path:
    if path.is_symlink():
        raise PortableBuildError(f"{label} 不能为符号链接：{path}")
    if not path.is_file():
        raise PortableBuildError(f"{label} 不存在或不是常规文件：{path}")
    if path.stat().st_size == 0:
        raise PortableBuildError(f"{label} 不能为空文件：{path}")
    return path


def _scan_text_for_privacy(content: str, label: str) -> None:
    for lineno, line in enumerate(content.splitlines(), 1):
        if redlines.PRIVATE_KEY_RE.search(line):
            raise PortableBuildError(f"{label}:{lineno} 检测到禁止的私钥块头")
        for match in redlines.REAL_WXID_RE.finditer(line):
            token = match.group(0)
            if not redlines.SYNTHETIC_WXID_PREFIX_RE.match(token):
                raise PortableBuildError(f"{label}:{lineno} 检测到疑似真实 wxid `{token}`")
        if redlines.PERSONAL_XWECHAT_PATH_RE.search(line):
            raise PortableBuildError(f"{label}:{lineno} 检测到含个人路径与 wxid 的 xwechat_files 路径")


def _render_portable_readme(version: str) -> str:
    ver_label = version.strip() or "unknown"
    return (
        f"ChatFolio Portable ({ver_label})\n"
        "========================================\n"
        "\n"
        "1. 便携模式说明\n"
        "   - 本目录包含 `.chatfolio-portable` 标记文件，程序启动后会自动进入便携模式。\n"
        "   - 所有本地配置与工作目录数据统一保存在当前程序目录下的 `data/` 与 `workspace/`，\n"
        "     不会写入系统 `%LOCALAPPDATA%` 目录。\n"
        "   - 程序对微信 `xwechat_files` 原目录全程保持严格只读，且禁止将本便携目录放在\n"
        "     微信 `xwechat_files` 或 `db_storage` 源目录内部。\n"
        "\n"
        "2. 随包内置组件\n"
        "   - `ChatFolio.exe`：主程序。\n"
        "   - `ffmpeg.exe`：CI 构建期校验注入的 LGPL 静态版 FFmpeg，用于离线解帧 WxAM 原图。\n"
        "   - `LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`：开源与第三方合规声明。\n"
        "\n"
        "3. 便携版升级方式\n"
        "   - 便携版支持在设置页检查新版本，但为保护本地目录结构与数据隔离，不执行自动就地覆盖安装。\n"
        "   - 升级时请关闭 ChatFolio，下载新版 Portable ZIP 后仅覆盖程序与声明文件，保留现有 `data/` 与 `workspace/`。\n"
    )


def build_portable_zip(
    *,
    app_exe: Path,
    ffmpeg_exe: Path,
    license_file: Path,
    third_party_notices: Path,
    ffmpeg_notice: Path,
    output_zip: Path,
    version: str = "",
) -> Path:
    if output_zip.is_symlink():
        raise PortableBuildError(f"输出 ZIP 路径不能为符号链接：{output_zip}")
    if output_zip.exists() and output_zip.is_dir():
        raise PortableBuildError(f"输出 ZIP 路径不能为目录：{output_zip}")
    if output_zip.suffix.lower() != ".zip":
        raise PortableBuildError(f"输出文件必须以 `.zip` 结尾：{output_zip}")

    _validate_regular_non_empty_file(app_exe, "主程序 ChatFolio.exe")
    _validate_regular_non_empty_file(ffmpeg_exe, "FFmpeg sidecar 可执行文件")
    _validate_regular_non_empty_file(license_file, "LICENSE 文件")
    _validate_regular_non_empty_file(third_party_notices, "THIRD_PARTY_NOTICES.md")
    _validate_regular_non_empty_file(ffmpeg_notice, FFMPEG_NOTICE_NAME)

    license_text = license_file.read_text(encoding="utf-8")
    notices_text = third_party_notices.read_text(encoding="utf-8")
    ffmpeg_notice_text = ffmpeg_notice.read_text(encoding="utf-8")
    marker_text = "ChatFolio Portable Mode Marker\n"
    readme_text = _render_portable_readme(version)

    _scan_text_for_privacy(license_text, "LICENSE")
    _scan_text_for_privacy(notices_text, "THIRD_PARTY_NOTICES.md")
    _scan_text_for_privacy(ffmpeg_notice_text, FFMPEG_NOTICE_NAME)
    _scan_text_for_privacy(readme_text, PORTABLE_README_NAME)

    output_zip.parent.mkdir(parents=True, exist_ok=True)
    tmp_zip = output_zip.parent / f".portable-{os.getpid()}-{secrets.token_hex(6)}.zip.tmp"

    file_entries: tuple[tuple[str, Path], ...] = (
        ("ChatFolio.exe", app_exe),
        ("ffmpeg.exe", ffmpeg_exe),
    )
    text_entries: tuple[tuple[str, str], ...] = (
        (PORTABLE_MARKER_NAME, marker_text),
        ("LICENSE", license_text),
        ("THIRD_PARTY_NOTICES.md", notices_text),
        (FFMPEG_NOTICE_NAME, ffmpeg_notice_text),
        (PORTABLE_README_NAME, readme_text),
    )

    try:
        with zipfile.ZipFile(tmp_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
            for arcname, src in file_entries:
                if arcname.lower() in FORBIDDEN_ARCHIVE_NAMES:
                    raise PortableBuildError(f"禁止写入敏感文件：{arcname}")
                zf.write(src, arcname=arcname)
            for arcname, content in text_entries:
                if arcname.lower() in FORBIDDEN_ARCHIVE_NAMES:
                    raise PortableBuildError(f"禁止写入敏感文件：{arcname}")
                info = zipfile.ZipInfo(arcname)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.external_attr = 0o644 << 16
                zf.writestr(info, content.encode("utf-8"))
        os.replace(tmp_zip, output_zip)
        return output_zip
    except Exception as exc:
        try:
            if tmp_zip.exists():
                tmp_zip.unlink()
        except OSError:
            pass
        if isinstance(exc, PortableBuildError):
            raise
        raise PortableBuildError(f"写入 Portable ZIP 失败（{output_zip}）：{exc}") from exc


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    repo_root = _default_repo_root()
    parser = argparse.ArgumentParser(description="组装 ChatFolio Windows Portable ZIP")
    parser.add_argument("--app-exe", type=Path, required=True, help="编译产物主程序 .exe 路径")
    parser.add_argument(
        "--ffmpeg-exe",
        type=Path,
        default=repo_root / "src-tauri" / "binaries" / "ffmpeg-x86_64-pc-windows-msvc.exe",
        help="经校验的 LGPL ffmpeg sidecar 可执行文件路径",
    )
    parser.add_argument(
        "--license",
        type=Path,
        default=repo_root / "LICENSE",
        help="LICENSE 文件路径",
    )
    parser.add_argument(
        "--third-party-notices",
        type=Path,
        default=repo_root / "THIRD_PARTY_NOTICES.md",
        help="THIRD_PARTY_NOTICES.md 路径",
    )
    parser.add_argument(
        "--ffmpeg-notice",
        type=Path,
        default=None,
        help="THIRD_PARTY_FFMPEG_LGPL.txt 路径（默认取 --ffmpeg-exe 同目录）",
    )
    parser.add_argument("--output", type=Path, required=True, help="输出 Portable ZIP 路径")
    parser.add_argument("--version", default="", help="发布版本号（用于 README-PORTABLE.txt 说明）")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        ffmpeg_notice = args.ffmpeg_notice or (args.ffmpeg_exe.parent / FFMPEG_NOTICE_NAME)
        result = build_portable_zip(
            app_exe=args.app_exe,
            ffmpeg_exe=args.ffmpeg_exe,
            license_file=args.license,
            third_party_notices=args.third_party_notices,
            ffmpeg_notice=ffmpeg_notice,
            output_zip=args.output,
            version=args.version,
        )
        print(f"Portable ZIP created: {result} ({result.stat().st_size} bytes)")
        return 0
    except PortableBuildError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
