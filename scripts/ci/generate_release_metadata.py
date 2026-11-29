#!/usr/bin/env python3
"""生成发布目录的 SHA256SUMS.txt 与 Tauri v2 updater latest.json 元数据。

仅依赖 Python 3 标准库：
- 当传入 `--nsis-exe`、`--sig-file`、`--version` 与 `--download-base-url` 时，
  先校验 HTTPS URL、非空签名与无隐私泄露，生成 `latest.json`。
- 为 `--dist-dir` 下所有顶层最终发布文件生成排序确定的 `SHA256SUMS.txt`。
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import secrets
import sys
from typing import Any, Sequence
import urllib.parse

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_redlines as redlines  # noqa: E402


SHA256SUMS_NAME = "SHA256SUMS.txt"
LATEST_JSON_NAME = "latest.json"
STREAM_CHUNK_BYTES = 64 * 1024


class ReleaseMetadataError(RuntimeError):
    """生成发布元数据过程中的受控错误。"""


def _compute_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def _scan_text_clean(content: str, label: str) -> None:
    for lineno, line in enumerate(content.splitlines(), 1):
        if redlines.PRIVATE_KEY_RE.search(line):
            raise ReleaseMetadataError(f"{label}:{lineno} 检测到私钥块头，严禁写入发布元数据")
        for match in redlines.REAL_WXID_RE.finditer(line):
            token = match.group(0)
            if not redlines.SYNTHETIC_WXID_PREFIX_RE.match(token):
                raise ReleaseMetadataError(f"{label}:{lineno} 检测到疑似真实 wxid `{token}`")
        if redlines.PERSONAL_XWECHAT_PATH_RE.search(line):
            raise ReleaseMetadataError(f"{label}:{lineno} 检测到含个人路径的 xwechat_files 文本")


def _write_text_atomic(target: Path, content: str) -> None:
    if target.is_symlink():
        raise ReleaseMetadataError(f"拒绝覆盖符号链接：{target}")
    tmp_path = target.parent / f".meta-{os.getpid()}-{secrets.token_hex(6)}.tmp"
    try:
        tmp_path.write_text(content, encoding="utf-8", newline="\n")
        os.replace(tmp_path, target)
    except OSError as exc:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise ReleaseMetadataError(f"写入元数据文件失败（{target}）：{exc}") from exc


def _validate_https_base_url(base_url: str) -> str:
    cleaned = base_url.strip().rstrip("/")
    parsed = urllib.parse.urlparse(cleaned)
    if parsed.scheme.lower() != "https":
        raise ReleaseMetadataError(f"`--download-base-url` 必须使用 https:// 协议：`{base_url}`")
    if not parsed.hostname:
        raise ReleaseMetadataError(f"`--download-base-url` 缺少有效主机名：`{base_url}`")
    if parsed.username is not None or parsed.password is not None:
        raise ReleaseMetadataError("`--download-base-url` 严禁包含账号密码凭据")
    return cleaned


def generate_latest_json(
    *,
    dist_dir: Path,
    nsis_exe: Path,
    sig_file: Path,
    version: str,
    download_base_url: str,
    notes: str,
    pub_date: str | None = None,
) -> Path:
    if nsis_exe.is_symlink() or not nsis_exe.is_file() or nsis_exe.stat().st_size == 0:
        raise ReleaseMetadataError(f"NSIS 安装包不存在、为空或为符号链接：{nsis_exe}")
    if sig_file.is_symlink() or not sig_file.is_file():
        raise ReleaseMetadataError(f"签名文件 `.sig` 不存在或为符号链接：{sig_file}")

    try:
        nsis_exe.resolve().relative_to(dist_dir.resolve())
    except ValueError as exc:
        raise ReleaseMetadataError(
            f"NSIS 安装包必须位于 `--dist-dir` 目录内：{nsis_exe}"
        ) from exc

    clean_version = version.strip().lstrip("v")
    if not clean_version:
        raise ReleaseMetadataError("`--version` 不能为空")

    signature = sig_file.read_text(encoding="utf-8").strip()
    if not signature:
        raise ReleaseMetadataError(f"签名文件为空：{sig_file}")
    _scan_text_clean(signature, sig_file.name)

    clean_notes = notes.strip() or f"MemoTrace {clean_version} Windows 发布版本。"
    _scan_text_clean(clean_notes, "release notes")

    base_url = _validate_https_base_url(download_base_url)
    download_url = f"{base_url}/{urllib.parse.quote(nsis_exe.name)}"

    if pub_date and pub_date.strip():
        clean_pub_date = pub_date.strip()
    else:
        clean_pub_date = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    payload: dict[str, Any] = {
        "version": clean_version,
        "notes": clean_notes,
        "pub_date": clean_pub_date,
        "platforms": {
            "windows-x86_64": {
                "signature": signature,
                "url": download_url,
            }
        },
    }

    target = dist_dir / LATEST_JSON_NAME
    _write_text_atomic(target, json.dumps(payload, ensure_ascii=False, indent=2) + "\n")
    return target


def generate_sha256sums(dist_dir: Path) -> Path:
    if not dist_dir.is_dir():
        raise ReleaseMetadataError(f"发布目录不存在：{dist_dir}")

    entries: list[Path] = []
    for item in sorted(dist_dir.iterdir(), key=lambda p: p.name):
        if item.name == SHA256SUMS_NAME or item.name.endswith(".tmp") or item.name.startswith("."):
            continue
        if item.is_symlink():
            raise ReleaseMetadataError(f"发布目录包含禁止的符号链接：{item}")
        if item.is_file():
            entries.append(item)

    if not entries:
        raise ReleaseMetadataError(f"发布目录中没有可用于生成 {SHA256SUMS_NAME} 的文件：{dist_dir}")

    lines = [f"{_compute_sha256(path)}  {path.name}" for path in entries]
    target = dist_dir / SHA256SUMS_NAME
    _write_text_atomic(target, "\n".join(lines) + "\n")
    return target


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="生成发布产物 SHA256SUMS.txt 与 latest.json")
    parser.add_argument("--dist-dir", type=Path, required=True, help="发布产物目录")
    parser.add_argument("--nsis-exe", type=Path, default=None, help="可选：NSIS 安装包路径")
    parser.add_argument("--sig-file", type=Path, default=None, help="可选：NSIS 对应的 .sig 签名文件")
    parser.add_argument("--version", default="", help="可选：版本号（生成 latest.json 时必填）")
    parser.add_argument(
        "--download-base-url",
        default="",
        help="可选：HTTPS 发布资产下载基址（例如 https://github.com/owner/repo/releases/download/v0.1.0）",
    )
    parser.add_argument("--notes", default="", help="可选：更新说明文本")
    parser.add_argument("--notes-file", type=Path, default=None, help="可选：更新说明文件路径")
    parser.add_argument("--pub-date", default="", help="可选：UTC RFC3339 发布时间")
    parser.add_argument(
        "--require-updater",
        action="store_true",
        help="强制要求同时生成 latest.json（缺参数直接失败）",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        if not args.dist_dir.is_dir():
            raise ReleaseMetadataError(f"发布目录不存在：{args.dist_dir}")

        wants_latest = any(
            [
                args.require_updater,
                args.nsis_exe is not None,
                args.sig_file is not None,
                bool(args.download_base_url.strip()),
            ]
        )
        generated_latest = False
        if wants_latest:
            if args.nsis_exe is None or args.sig_file is None or not args.version.strip() or not args.download_base_url.strip():
                raise ReleaseMetadataError(
                    "生成 latest.json 必须同时提供 `--nsis-exe`、`--sig-file`、`--version` 与 `--download-base-url`"
                )
            notes_text = args.notes
            if args.notes_file is not None:
                if not args.notes_file.is_file():
                    raise ReleaseMetadataError(f"`--notes-file` 不存在：{args.notes_file}")
                notes_text = args.notes_file.read_text(encoding="utf-8")
            generate_latest_json(
                dist_dir=args.dist_dir,
                nsis_exe=args.nsis_exe,
                sig_file=args.sig_file,
                version=args.version,
                download_base_url=args.download_base_url,
                notes=notes_text,
                pub_date=args.pub_date or None,
            )
            generated_latest = True

        sums_path = generate_sha256sums(args.dist_dir)
        print(
            f"Release metadata generated: {sums_path} "
            f"(latest.json={'yes' if generated_latest else 'no'})"
        )
        return 0
    except ReleaseMetadataError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
