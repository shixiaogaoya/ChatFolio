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
import re
import secrets
import sys
from typing import Any, Sequence
import urllib.parse

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_redlines as redlines  # noqa: E402


SHA256SUMS_NAME = "SHA256SUMS.txt"
LATEST_JSON_NAME = "latest.json"
BUNDLE_METADATA_NAME = "bundle-metadata.json"
COMMIT_SHA_RE = re.compile(r"^[0-9a-fA-F]{40}$")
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


def _validate_nsis_pair(
    *,
    dist_dir: Path,
    nsis_exe: Path,
    sig_file: Path,
    label: str,
) -> tuple[str, str]:
    if nsis_exe.is_symlink() or not nsis_exe.is_file() or nsis_exe.stat().st_size == 0:
        raise ReleaseMetadataError(f"{label} NSIS 安装包不存在、为空或为符号链接：{nsis_exe}")
    if sig_file.is_symlink() or not sig_file.is_file():
        raise ReleaseMetadataError(f"{label} 签名文件 `.sig` 不存在或为符号链接：{sig_file}")

    try:
        nsis_exe.resolve().relative_to(dist_dir.resolve())
    except ValueError as exc:
        raise ReleaseMetadataError(
            f"{label} NSIS 安装包必须位于 `--dist-dir` 目录内：{nsis_exe}"
        ) from exc

    signature = sig_file.read_text(encoding="utf-8").strip()
    if not signature:
        raise ReleaseMetadataError(f"{label} 签名文件为空：{sig_file}")
    _scan_text_clean(signature, sig_file.name)
    return nsis_exe.name, signature


def generate_latest_json(
    *,
    dist_dir: Path,
    nsis_exe: Path,
    sig_file: Path,
    version: str,
    download_base_url: str,
    notes: str,
    pub_date: str | None = None,
    lite_nsis_exe: Path | None = None,
    lite_sig_file: Path | None = None,
) -> Path:
    if (lite_nsis_exe is None) != (lite_sig_file is None):
        raise ReleaseMetadataError("`--lite-nsis-exe` 与 `--lite-sig-file` 必须同时提供或同时省略")

    full_name, full_signature = _validate_nsis_pair(
        dist_dir=dist_dir,
        nsis_exe=nsis_exe,
        sig_file=sig_file,
        label="完整版",
    )

    clean_version = version.strip().lstrip("v")
    if not clean_version:
        raise ReleaseMetadataError("`--version` 不能为空")

    clean_notes = notes.strip() or f"ChatFolio {clean_version} Windows 发布版本。"
    _scan_text_clean(clean_notes, "release notes")

    base_url = _validate_https_base_url(download_base_url)
    download_url = f"{base_url}/{urllib.parse.quote(full_name)}"

    if pub_date and pub_date.strip():
        clean_pub_date = pub_date.strip()
    else:
        clean_pub_date = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    platforms: dict[str, Any] = {
        "windows-x86_64": {
            "signature": full_signature,
            "url": download_url,
        }
    }

    if lite_nsis_exe is not None and lite_sig_file is not None:
        lite_name, lite_signature = _validate_nsis_pair(
            dist_dir=dist_dir,
            nsis_exe=lite_nsis_exe,
            sig_file=lite_sig_file,
            label="纯净版",
        )
        if lite_name == full_name:
            raise ReleaseMetadataError(
                f"完整版与纯净版 NSIS 安装包不得指向同一文件名：`{lite_name}`"
            )
        platforms["windows-x86_64-lite"] = {
            "signature": lite_signature,
            "url": f"{base_url}/{urllib.parse.quote(lite_name)}",
        }

    payload: dict[str, Any] = {
        "version": clean_version,
        "notes": clean_notes,
        "pub_date": clean_pub_date,
        "platforms": platforms,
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


def generate_bundle_metadata(
    *,
    output_path: Path,
    dist_dir: Path,
    commit_sha: str,
    version: str,
    signed: bool,
    source_event: str = "",
    source_ref: str = "",
    workflow_run_id: str = "",
    built_at: str | None = None,
) -> Path:
    """生成位于发布目录之外的构建产物元数据 JSON（供 release.yml 复验签名与来源）。"""
    if not dist_dir.is_dir():
        raise ReleaseMetadataError(f"发布目录不存在：{dist_dir}")
    if output_path.is_symlink():
        raise ReleaseMetadataError(f"拒绝覆盖符号链接元数据路径：{output_path}")
    if output_path.exists() and output_path.is_dir():
        raise ReleaseMetadataError(f"元数据输出路径为目录，拒绝写入：{output_path}")

    resolved_dist = dist_dir.resolve()
    resolved_output = output_path.resolve()
    try:
        resolved_output.relative_to(resolved_dist)
    except ValueError:
        pass
    else:
        raise ReleaseMetadataError(
            f"`--bundle-metadata` 必须位于 `--dist-dir` 目录之外：{output_path}"
        )

    clean_version = version.strip().lstrip("v")
    if not clean_version:
        raise ReleaseMetadataError("生成产物元数据必须提供非空版本号（`--bundle-version` 或 `--version`）")

    clean_sha = commit_sha.strip().lower()
    if not COMMIT_SHA_RE.match(clean_sha):
        raise ReleaseMetadataError(f"`--commit-sha` 必须为 40 位十六进制提交哈希：{commit_sha!r}")

    sums_path = dist_dir / SHA256SUMS_NAME
    if not sums_path.is_file() or sums_path.is_symlink():
        raise ReleaseMetadataError(f"发布目录缺少有效的 {SHA256SUMS_NAME}：{sums_path}")
    sums_sha256 = _compute_sha256(sums_path).lower()

    if signed:
        latest_path = dist_dir / LATEST_JSON_NAME
        if not latest_path.is_file() or latest_path.is_symlink():
            raise ReleaseMetadataError("标记 `--signed` 时发布目录必须包含 `latest.json`")
        sig_files = [
            item
            for item in dist_dir.iterdir()
            if item.is_file() and not item.is_symlink() and item.name.endswith(".exe.sig")
        ]
        if not sig_files:
            raise ReleaseMetadataError("标记 `--signed` 时发布目录必须包含至少一个 `*.exe.sig` 签名文件")

    clean_built_at = (
        built_at.strip()
        if built_at and built_at.strip()
        else datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    )
    payload: dict[str, Any] = {
        "schema_version": 1,
        "commit_sha": clean_sha,
        "version": clean_version,
        "signed": bool(signed),
        "signature_status": "signed" if signed else "unsigned",
        "source_event": source_event.strip(),
        "source_ref": source_ref.strip(),
        "workflow_run_id": workflow_run_id.strip(),
        "built_at": clean_built_at,
        "dist_sha256sums_sha256": sums_sha256,
    }
    content = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    _scan_text_clean(content, resolved_output.name)

    resolved_output.parent.mkdir(parents=True, exist_ok=True)
    _write_text_atomic(resolved_output, content)
    return resolved_output


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="生成发布产物 SHA256SUMS.txt 与 latest.json")
    parser.add_argument("--dist-dir", type=Path, required=True, help="发布产物目录")
    parser.add_argument("--nsis-exe", type=Path, default=None, help="可选：完整版 NSIS 安装包路径")
    parser.add_argument("--sig-file", type=Path, default=None, help="可选：完整版 NSIS 对应的 .sig 签名文件")
    parser.add_argument("--lite-nsis-exe", type=Path, default=None, help="可选：纯净版 NSIS 安装包路径")
    parser.add_argument("--lite-sig-file", type=Path, default=None, help="可选：纯净版 NSIS 对应的 .sig 签名文件")
    parser.add_argument(
        "--require-lite-updater",
        action="store_true",
        help="强制要求同时生成 windows-x86_64-lite 纯净版更新轨道条目",
    )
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
    parser.add_argument(
        "--bundle-metadata",
        type=Path,
        default=None,
        help="可选：输出构建产物元数据 JSON 路径（须位于 --dist-dir 之外）",
    )
    parser.add_argument(
        "--commit-sha",
        default="",
        help="可选：构建来源 40 位 Git commit SHA（生成 --bundle-metadata 时必填）",
    )
    parser.add_argument(
        "--signed",
        action="store_true",
        help="标记产物为已签名（signed）；未传时标记为 unsigned",
    )
    parser.add_argument(
        "--source-event",
        default="",
        help="可选：触发构建的 GitHub event 名称",
    )
    parser.add_argument(
        "--source-ref",
        default="",
        help="可选：触发构建的 Git ref",
    )
    parser.add_argument(
        "--workflow-run-id",
        default="",
        help="可选：构建所属 GitHub Actions run ID",
    )
    parser.add_argument(
        "--bundle-version",
        default="",
        help="可选：写入产物元数据的包版本号（默认回落 --version）",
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
                args.require_lite_updater,
                args.nsis_exe is not None,
                args.sig_file is not None,
                args.lite_nsis_exe is not None,
                args.lite_sig_file is not None,
                bool(args.download_base_url.strip()),
            ]
        )
        generated_latest = False
        if wants_latest:
            if args.nsis_exe is None or args.sig_file is None or not args.version.strip() or not args.download_base_url.strip():
                raise ReleaseMetadataError(
                    "生成 latest.json 必须同时提供 `--nsis-exe`、`--sig-file`、`--version` 与 `--download-base-url`"
                )
            if (args.lite_nsis_exe is None) != (args.lite_sig_file is None):
                raise ReleaseMetadataError(
                    "`--lite-nsis-exe` 与 `--lite-sig-file` 必须同时提供或同时省略"
                )
            if args.require_lite_updater and (args.lite_nsis_exe is None or args.lite_sig_file is None):
                raise ReleaseMetadataError(
                    "已启用 `--require-lite-updater`，必须同时提供 `--lite-nsis-exe` 与 `--lite-sig-file`"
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
                lite_nsis_exe=args.lite_nsis_exe,
                lite_sig_file=args.lite_sig_file,
            )
            generated_latest = True

        sums_path = generate_sha256sums(args.dist_dir)
        meta_path: Path | None = None
        if args.bundle_metadata is not None:
            bundle_ver = args.bundle_version.strip() or args.version.strip()
            meta_path = generate_bundle_metadata(
                output_path=args.bundle_metadata,
                dist_dir=args.dist_dir,
                commit_sha=args.commit_sha,
                version=bundle_ver,
                signed=args.signed,
                source_event=args.source_event,
                source_ref=args.source_ref,
                workflow_run_id=args.workflow_run_id,
            )
        print(
            f"Release metadata generated: {sums_path} "
            f"(latest.json={'yes' if generated_latest else 'no'}"
            f"{f', bundle_metadata={meta_path}' if meta_path is not None else ''})"
        )
        return 0
    except ReleaseMetadataError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
