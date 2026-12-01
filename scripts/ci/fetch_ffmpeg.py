#!/usr/bin/env python3
"""CI 构建期 LGPL FFmpeg 清单校验、安全获取与合规验真脚本。

仅依赖 Python 3 标准库，兼容 Windows 与 Linux：
1. `--verify-manifest`：离线校验 `scripts/ci/ffmpeg-manifest.json`（HTTPS、不可变 tag、LGPL 许可、64 位 hex SHA-256 与安全路径）。
2. 流式下载或 `--local-archive` 校验：强制核对压缩包 `archive_sha256`，禁止绕过完整性验证。
3. ZIP 安全提取：全量拦截绝对路径、盘符、`..` 路径穿越与 POSIX 符号链接成员，防 zip-slip 与 zip bomb。
4. 可选 `binary_sha256` 校验与 `--verify-lgpl` 实测：在原子替换目标路径前执行 `-buildconf`、`-decoders`、`-encoders`，
   严格拒绝 `--enable-gpl` / `--enable-nonfree` 并验证具备 `hevc` 解码器及 `mjpeg`/`png` 编码器。
5. 原子落盘与伴随声明：校验全部通过后原子替换目标路径并在同目录生成 `THIRD_PARTY_FFMPEG_LGPL.txt`；任意失败立即清理临时文件并退出非零。
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
from typing import Any, Sequence
import urllib.error
import urllib.parse
import urllib.request
import zipfile


ALLOWED_LGPL_LICENSES = frozenset({
    "LGPL-2.1-only",
    "LGPL-2.1-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
})

FORBIDDEN_TAG_TOKENS = frozenset({
    "latest",
    "nightly",
    "rolling",
    "master",
    "main",
    "head",
})

SHA256_HEX_RE = re.compile(r"^[0-9a-fA-F]{64}$")
SOURCE_REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
IMMUTABLE_TAG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{1,127}$")
TARGET_TRIPLE_RE = re.compile(r"^[a-z0-9_]+-[a-z0-9_]+-[a-z0-9_]+(?:-[a-z0-9_]+)?$")
LGPL_SEGMENT_RE = re.compile(r"(?:^|[-_.])lgpl(?:[-_.]|$)", re.IGNORECASE)
GPL_SEGMENT_RE = re.compile(r"(?:^|[-_.])gpl(?:[-_.]|$)", re.IGNORECASE)
SHARED_SEGMENT_RE = re.compile(r"(?:^|[-_.])shared(?:[-_.]|$)", re.IGNORECASE)
NONFREE_SEGMENT_RE = re.compile(r"(?:^|[-_.])nonfree(?:[-_.]|$)", re.IGNORECASE)
ENABLE_GPL_RE = re.compile(r"(?<!\S)--enable-gpl(?=\s|$)")
ENABLE_NONFREE_RE = re.compile(r"(?<!\S)--enable-nonfree(?=\s|$)")
HEVC_DECODER_RE = re.compile(r"^\s*[A-Za-z.]{4,}\s+hevc\b", re.MULTILINE)
MJPEG_ENCODER_RE = re.compile(r"^\s*[A-Za-z.]{4,}\s+mjpeg\b", re.MULTILINE)
PNG_ENCODER_RE = re.compile(r"^\s*[A-Za-z.]{4,}\s+png\b", re.MULTILINE)
GIF_ENCODER_RE = re.compile(r"^\s*[A-Za-z.]{4,}\s+gif\b", re.MULTILINE)
DRIVE_PREFIX_RE = re.compile(r"^[A-Za-z]:")

STREAM_CHUNK_BYTES = 64 * 1024
MAX_DOWNLOAD_BYTES = 512 * 1024 * 1024  # 512 MiB
MAX_EXTRACTED_BINARY_BYTES = 512 * 1024 * 1024  # 512 MiB
DOWNLOAD_TIMEOUT_SECONDS = 120
VERIFY_CMD_TIMEOUT_SECONDS = 30
NOTICE_FILENAME = "THIRD_PARTY_FFMPEG_LGPL.txt"


class FfmpegFetchError(RuntimeError):
    """FFmpeg 清单校验、下载、提取或 LGPL 验真过程中的受控错误。"""


@dataclass(frozen=True)
class FfmpegManifest:
    schema_version: int
    version: str
    license: str
    source_repo: str
    release_tag: str
    asset_name: str
    download_url: str
    archive_sha256: str
    binary_member_suffix: str
    binary_sha256: str
    target_triple: str
    output_rel_path: str


def _default_repo_root() -> Path:
    cwd = Path.cwd()
    if (cwd / "Cargo.toml").is_file() and (cwd / "scripts" / "ci").is_dir():
        return cwd
    return Path(__file__).resolve().parents[2]


def _default_manifest_path() -> Path:
    return Path(__file__).resolve().parent / "ffmpeg-manifest.json"


def _is_valid_sha256(value: str) -> bool:
    return bool(SHA256_HEX_RE.match(value)) and len(set(value.lower())) > 1


def _require_non_empty_str(data: dict[str, Any], key: str, errors: list[str]) -> str:
    raw = data.get(key)
    if not isinstance(raw, str) or not raw.strip():
        errors.append(f"字段 `{key}` 必须为非空字符串")
        return ""
    if raw != raw.strip():
        errors.append(f"字段 `{key}` 不得包含首尾空白字符")
    return raw.strip()


def _validate_safe_rel_posix_path(path_text: str, field_name: str, errors: list[str]) -> None:
    if not path_text:
        return
    if "\\" in path_text or "\x00" in path_text:
        errors.append(f"字段 `{field_name}` 必须使用 POSIX `/` 分隔且不得包含空字节")
        return
    if path_text.startswith("/") or DRIVE_PREFIX_RE.match(path_text):
        errors.append(f"字段 `{field_name}` 必须为相对路径，禁止绝对路径或盘符")
        return
    parts = path_text.split("/")
    if any(part in ("", ".", "..") for part in parts):
        errors.append(f"字段 `{field_name}` 包含非法路径段（`.`、`..` 或空段）")


def validate_manifest_dict(data: Any) -> FfmpegManifest:
    """严格离线校验 FFmpeg 清单字典，返回强类型 `FfmpegManifest`。"""
    if not isinstance(data, dict):
        raise FfmpegFetchError("清单根节点必须为 JSON 对象")

    errors: list[str] = []

    schema_version = data.get("schema_version")
    if isinstance(schema_version, bool) or schema_version != 1:
        errors.append("字段 `schema_version` 必须为整数 `1`")

    version = _require_non_empty_str(data, "version", errors)
    license_id = _require_non_empty_str(data, "license", errors)
    source_repo = _require_non_empty_str(data, "source_repo", errors)
    release_tag = _require_non_empty_str(data, "release_tag", errors)
    asset_name = _require_non_empty_str(data, "asset_name", errors)
    download_url = _require_non_empty_str(data, "download_url", errors)
    archive_sha256 = _require_non_empty_str(data, "archive_sha256", errors)
    binary_member_suffix = _require_non_empty_str(data, "binary_member_suffix", errors)
    target_triple = _require_non_empty_str(data, "target_triple", errors)
    output_rel_path = _require_non_empty_str(data, "output_rel_path", errors)

    if "binary_sha256" not in data or not isinstance(data.get("binary_sha256"), str):
        errors.append("字段 `binary_sha256` 必须存在且为字符串（未知时可为空字符串 `\"\"`）")
        binary_sha256 = ""
    else:
        binary_sha256 = data["binary_sha256"].strip()
        if binary_sha256 and not _is_valid_sha256(binary_sha256):
            errors.append("字段 `binary_sha256` 非空时必须为有效的 64 位十六进制 SHA-256")

    if license_id and license_id not in ALLOWED_LGPL_LICENSES:
        errors.append(
            f"字段 `license` 必须为允许的 LGPL 许可之一（{', '.join(sorted(ALLOWED_LGPL_LICENSES))}），当前为 `{license_id}`"
        )

    if source_repo and not SOURCE_REPO_RE.match(source_repo):
        errors.append(f"字段 `source_repo` 格式非法（应为 `owner/repo`）：`{source_repo}`")

    if release_tag:
        tag_lower = release_tag.lower()
        if not IMMUTABLE_TAG_RE.match(release_tag):
            errors.append(f"字段 `release_tag` 包含非法字符：`{release_tag}`")
        if tag_lower in FORBIDDEN_TAG_TOKENS or "latest" in tag_lower or "nightly" in tag_lower:
            errors.append(f"字段 `release_tag` 禁止使用滚动标签（如 `latest`/`nightly`）：`{release_tag}`")

    if asset_name:
        if "/" in asset_name or "\\" in asset_name or ".." in asset_name:
            errors.append(f"字段 `asset_name` 必须为单一文件名：`{asset_name}`")
        if not asset_name.lower().endswith(".zip"):
            errors.append(f"字段 `asset_name` 必须为 `.zip` 压缩包：`{asset_name}`")
        if not LGPL_SEGMENT_RE.search(asset_name):
            errors.append(f"字段 `asset_name` 必须显式标识 `lgpl` 构建：`{asset_name}`")
        if GPL_SEGMENT_RE.search(asset_name):
            errors.append(f"字段 `asset_name` 禁止使用 GPL 构建：`{asset_name}`")
        if NONFREE_SEGMENT_RE.search(asset_name):
            errors.append(f"字段 `asset_name` 禁止使用 nonfree 构建：`{asset_name}`")
        if SHARED_SEGMENT_RE.search(asset_name):
            errors.append(f"字段 `asset_name` 禁止使用 `-shared` 多 DLL 构建，请选用静态单文件 LGPL 包：`{asset_name}`")

    if download_url:
        parsed = urllib.parse.urlparse(download_url)
        if parsed.scheme.lower() != "https":
            errors.append(f"字段 `download_url` 必须使用 `https://` 协议：`{download_url}`")
        if not parsed.netloc:
            errors.append(f"字段 `download_url` 缺少主机名：`{download_url}`")
        path_lower = parsed.path.lower()
        if "/latest/" in path_lower or path_lower.endswith("/latest"):
            errors.append(f"字段 `download_url` 禁止指向滚动 `/latest/` 路径：`{download_url}`")
        if release_tag and f"/{release_tag}/" not in parsed.path:
            errors.append(f"字段 `download_url` 路径必须包含固定不可变 `release_tag`（`/{release_tag}/`）")
        if asset_name and not parsed.path.endswith(f"/{asset_name}"):
            errors.append(f"字段 `download_url` 路径必须以 `/{asset_name}` 结尾")

    if archive_sha256 and not _is_valid_sha256(archive_sha256):
        errors.append("字段 `archive_sha256` 必须为有效的 64 位十六进制 SHA-256（禁止全零等占位值）")

    _validate_safe_rel_posix_path(binary_member_suffix, "binary_member_suffix", errors)
    _validate_safe_rel_posix_path(output_rel_path, "output_rel_path", errors)

    if target_triple and not TARGET_TRIPLE_RE.match(target_triple):
        errors.append(f"字段 `target_triple` 格式非法：`{target_triple}`")

    if output_rel_path:
        if not output_rel_path.startswith("src-tauri/binaries/"):
            errors.append("字段 `output_rel_path` 必须位于 `src-tauri/binaries/` 目录下")
        if target_triple and f"-{target_triple}" not in Path(output_rel_path).name:
            errors.append(f"字段 `output_rel_path` 文件名必须包含 `-{target_triple}` 后缀以适配 Tauri externalBin")
        if "windows" in target_triple and not output_rel_path.lower().endswith(".exe"):
            errors.append("Windows 目标三元组的 `output_rel_path` 必须以 `.exe` 结尾")

    if errors:
        detail = "\n  - ".join(errors)
        raise FfmpegFetchError(f"FFmpeg 清单校验失败：\n  - {detail}")

    return FfmpegManifest(
        schema_version=int(schema_version),
        version=version,
        license=license_id,
        source_repo=source_repo,
        release_tag=release_tag,
        asset_name=asset_name,
        download_url=download_url,
        archive_sha256=archive_sha256.lower(),
        binary_member_suffix=binary_member_suffix,
        binary_sha256=binary_sha256.lower(),
        target_triple=target_triple,
        output_rel_path=output_rel_path,
    )


def load_and_verify_manifest(manifest_path: Path) -> FfmpegManifest:
    if not manifest_path.is_file():
        raise FfmpegFetchError(f"清单文件不存在：{manifest_path}")
    try:
        raw_text = manifest_path.read_text(encoding="utf-8")
        data = json.loads(raw_text)
    except (OSError, json.JSONDecodeError) as exc:
        raise FfmpegFetchError(f"读取或解析清单 JSON 失败（{manifest_path}）：{exc}") from exc
    return validate_manifest_dict(data)


def compute_file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


class _HttpsOnlyRedirectHandler(urllib.request.HTTPRedirectHandler):
    """拒绝任何从 HTTPS 降级到非 HTTPS 的 HTTP 重定向。"""

    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: Any,
        code: int,
        msg: str,
        headers: Any,
        newurl: str,
    ) -> urllib.request.Request | None:
        parsed = urllib.parse.urlparse(newurl)
        if parsed.scheme.lower() != "https":
            raise FfmpegFetchError(f"下载重定向被拒绝：仅允许 https://，实际目标为 `{newurl}`")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _safe_unlink(path: Path | None) -> None:
    if path is None:
        return
    try:
        if path.exists() or path.is_symlink():
            path.unlink()
    except OSError:
        pass


def _make_staging_path(directory: Path, prefix: str, suffix: str) -> Path:
    token = f"{os.getpid()}-{secrets.token_hex(6)}"
    return directory / f".{prefix}-{token}{suffix}"


def _download_archive_streaming(url: str, dest_dir: Path, expected_sha256: str) -> Path:
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme.lower() != "https":
        raise FfmpegFetchError(f"仅允许使用 https:// 下载压缩包：{url}")

    staging_zip = _make_staging_path(dest_dir, "ffmpeg-download", ".zip.tmp")
    opener = urllib.request.build_opener(_HttpsOnlyRedirectHandler)
    req = urllib.request.Request(
        url,
        headers={"User-Agent": "ChatFolio-CI-FFmpeg-Fetcher/1.0"},
    )
    digest = hashlib.sha256()
    total_bytes = 0

    try:
        with opener.open(req, timeout=DOWNLOAD_TIMEOUT_SECONDS) as resp, staging_zip.open("wb") as out_fh:
            while True:
                chunk = resp.read(STREAM_CHUNK_BYTES)
                if not chunk:
                    break
                total_bytes += len(chunk)
                if total_bytes > MAX_DOWNLOAD_BYTES:
                    raise FfmpegFetchError(
                        f"下载体积超过上限（{MAX_DOWNLOAD_BYTES} 字节），已中止"
                    )
                digest.update(chunk)
                out_fh.write(chunk)
    except FfmpegFetchError:
        _safe_unlink(staging_zip)
        raise
    except (urllib.error.URLError, OSError, TimeoutError) as exc:
        _safe_unlink(staging_zip)
        raise FfmpegFetchError(f"下载 FFmpeg 压缩包失败（{url}）：{exc}") from exc

    actual_sha256 = digest.hexdigest().lower()
    if actual_sha256 != expected_sha256.lower():
        _safe_unlink(staging_zip)
        raise FfmpegFetchError(
            f"下载压缩包 SHA-256 校验失败：期望 {expected_sha256.lower()}，实际 {actual_sha256}"
        )
    return staging_zip


def _normalize_and_validate_zip_entry_name(raw_name: str) -> str:
    if not raw_name or "\x00" in raw_name:
        raise FfmpegFetchError(f"ZIP 压缩包包含空路径或非法空字节成员：{raw_name!r}")
    if raw_name.startswith(("/", "\\")):
        raise FfmpegFetchError(f"ZIP 压缩包包含绝对路径成员（疑似 zip-slip）：{raw_name!r}")

    normalized = raw_name.replace("\\", "/")
    if DRIVE_PREFIX_RE.match(normalized) or ":" in normalized:
        raise FfmpegFetchError(f"ZIP 压缩包包含盘符路径成员（疑似 zip-slip）：{raw_name!r}")

    stripped = normalized
    while stripped.startswith("./"):
        stripped = stripped[2:]

    parts = [part for part in stripped.split("/") if part]
    if any(part == ".." for part in parts):
        raise FfmpegFetchError(f"ZIP 压缩包包含 `..` 路径穿越成员（疑似 zip-slip）：{raw_name!r}")

    return "/".join(parts)


def _is_zip_symlink(info: zipfile.ZipInfo) -> bool:
    mode = (info.external_attr >> 16) & 0o170000
    return mode == stat.S_IFLNK


def _extract_member_safely(
    archive_path: Path,
    member_suffix: str,
    dest_dir: Path,
    target_suffix: str,
) -> tuple[Path, str]:
    """扫描整个 ZIP 防范 zip-slip 并安全流式提取唯一目标成员至 staging 文件。"""
    suffix_norm = member_suffix.strip("/").lower()
    staging_bin = _make_staging_path(dest_dir, "ffmpeg-bin", target_suffix or ".tmp")

    try:
        with zipfile.ZipFile(archive_path, "r") as zf:
            matched_infos: list[zipfile.ZipInfo] = []
            for info in zf.infolist():
                if _is_zip_symlink(info):
                    raise FfmpegFetchError(
                        f"ZIP 压缩包包含禁止的符号链接成员：{info.filename!r}"
                    )
                clean_rel = _normalize_and_validate_zip_entry_name(info.filename)
                if info.is_dir() or not clean_rel:
                    continue
                clean_lower = clean_rel.lower()
                if clean_lower == suffix_norm or clean_lower.endswith(f"/{suffix_norm}"):
                    matched_infos.append(info)

            if not matched_infos:
                raise FfmpegFetchError(
                    f"ZIP 压缩包中未找到匹配后缀 `{member_suffix}` 的目标可执行文件"
                )
            if len(matched_infos) > 1:
                names = ", ".join(item.filename for item in matched_infos)
                raise FfmpegFetchError(
                    f"ZIP 压缩包中存在多个匹配 `{member_suffix}` 的歧义成员：{names}"
                )

            target_info = matched_infos[0]
            digest = hashlib.sha256()
            extracted_bytes = 0
            with zf.open(target_info, "r") as src_fh, staging_bin.open("wb") as out_fh:
                while True:
                    chunk = src_fh.read(STREAM_CHUNK_BYTES)
                    if not chunk:
                        break
                    extracted_bytes += len(chunk)
                    if extracted_bytes > MAX_EXTRACTED_BINARY_BYTES:
                        raise FfmpegFetchError(
                            f"解压出的二进制体积超过上限（{MAX_EXTRACTED_BINARY_BYTES} 字节），已中止"
                        )
                    digest.update(chunk)
                    out_fh.write(chunk)

        if extracted_bytes == 0:
            raise FfmpegFetchError("解压出的 FFmpeg 可执行文件为空文件")

        try:
            os.chmod(staging_bin, 0o755)
        except OSError:
            pass

        return staging_bin, digest.hexdigest().lower()
    except FfmpegFetchError:
        _safe_unlink(staging_bin)
        raise
    except (zipfile.BadZipFile, OSError) as exc:
        _safe_unlink(staging_bin)
        raise FfmpegFetchError(f"读取或解压 ZIP 压缩包失败（{archive_path}）：{exc}") from exc


def _run_ffmpeg_probe(binary_path: Path, flag: str) -> str:
    try:
        proc = subprocess.run(
            [str(binary_path), flag],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=VERIFY_CMD_TIMEOUT_SECONDS,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise FfmpegFetchError(f"执行 `{binary_path} {flag}` 失败：{exc}") from exc

    combined = f"{proc.stdout or ''}\n{proc.stderr or ''}".strip()
    if proc.returncode != 0:
        tail = combined.splitlines()[-1] if combined else f"exit code {proc.returncode}"
        raise FfmpegFetchError(
            f"执行 `{binary_path.name} {flag}` 返回非零状态码 {proc.returncode}：{tail}"
        )
    return combined


def verify_lgpl_binary(binary_path: Path) -> None:
    """校验 FFmpeg 构建配置为纯 LGPL（无 GPL/nonfree）且具备 hevc 解码器与 mjpeg/png 编码器。"""
    if not binary_path.is_file() or binary_path.is_symlink():
        raise FfmpegFetchError(f"待校验的 FFmpeg 可执行文件不存在或为符号链接：{binary_path}")

    buildconf = _run_ffmpeg_probe(binary_path, "-buildconf")
    if not buildconf or "--" not in buildconf:
        raise FfmpegFetchError(
            f"`{binary_path.name} -buildconf` 输出异常（未包含有效编译配置标志）"
        )
    if ENABLE_GPL_RE.search(buildconf):
        raise FfmpegFetchError(
            f"LGPL 合规校验失败：`{binary_path.name} -buildconf` 包含禁止的 `--enable-gpl`"
        )
    if ENABLE_NONFREE_RE.search(buildconf):
        raise FfmpegFetchError(
            f"LGPL 合规校验失败：`{binary_path.name} -buildconf` 包含禁止的 `--enable-nonfree`"
        )

    decoders = _run_ffmpeg_probe(binary_path, "-decoders")
    if not HEVC_DECODER_RE.search(decoders):
        raise FfmpegFetchError(
            f"编解码能力校验失败：`{binary_path.name} -decoders` 未检测到必需的 `hevc` 解码器"
        )

    encoders = _run_ffmpeg_probe(binary_path, "-encoders")
    missing_encoders: list[str] = []
    if not MJPEG_ENCODER_RE.search(encoders):
        missing_encoders.append("mjpeg")
    if not PNG_ENCODER_RE.search(encoders):
        missing_encoders.append("png")
    if not GIF_ENCODER_RE.search(encoders):
        missing_encoders.append("gif")
    if missing_encoders:
        raise FfmpegFetchError(
            f"编解码能力校验失败：`{binary_path.name} -encoders` 缺少必需编码器：{', '.join(missing_encoders)}"
        )


def _render_notice_text(manifest: FfmpegManifest, actual_binary_sha256: str) -> str:
    return (
        "Third-Party Notice: FFmpeg (LGPL Build)\n"
        "========================================\n"
        f"Component: FFmpeg\n"
        f"Version: {manifest.version}\n"
        f"License: {manifest.license}\n"
        f"Source Repository: https://github.com/{manifest.source_repo}\n"
        f"Release Tag: {manifest.release_tag}\n"
        f"Archive Asset: {manifest.asset_name}\n"
        f"Download URL: {manifest.download_url}\n"
        f"Archive SHA-256: {manifest.archive_sha256}\n"
        f"Binary SHA-256: {actual_binary_sha256}\n"
        f"Target Triple: {manifest.target_triple}\n"
        "\n"
        "Compliance Notes:\n"
        "- This bundled FFmpeg sidecar is built under the LGPL license without\n"
        "  --enable-gpl or --enable-nonfree.\n"
        "- Corresponding source code and build scripts are available from the upstream\n"
        f"  FFmpeg-Builds repository (https://github.com/{manifest.source_repo})\n"
        "  and the official FFmpeg project (https://ffmpeg.org/legal.html).\n"
        "- This file is generated at CI build time alongside the sidecar binary and\n"
        "  must not be committed with binary executables into the Git repository.\n"
    )


def _write_notice_atomic(notice_path: Path, content: str) -> None:
    if notice_path.is_symlink():
        raise FfmpegFetchError(f"拒绝覆盖符号链接声明文件：{notice_path}")
    staging_notice = _make_staging_path(notice_path.parent, "ffmpeg-notice", ".txt.tmp")
    try:
        staging_notice.write_text(content, encoding="utf-8", newline="\n")
        os.replace(staging_notice, notice_path)
    except OSError as exc:
        _safe_unlink(staging_notice)
        raise FfmpegFetchError(f"写入 LGPL 合规声明文件失败（{notice_path}）：{exc}") from exc


def _existing_output_is_valid(
    output_path: Path,
    notice_path: Path,
    manifest: FfmpegManifest,
    verify_lgpl: bool,
) -> tuple[bool, str]:
    if not output_path.exists() or output_path.is_symlink() or not output_path.is_file():
        return False, ""
    if output_path.stat().st_size == 0:
        return False, ""

    actual_sha256 = compute_file_sha256(output_path).lower()
    if manifest.binary_sha256:
        if actual_sha256 != manifest.binary_sha256.lower():
            return False, ""
    else:
        if not notice_path.is_file() or notice_path.is_symlink():
            return False, ""
        try:
            notice_text = notice_path.read_text(encoding="utf-8")
        except OSError:
            return False, ""
        expected_lines = (
            f"Release Tag: {manifest.release_tag}",
            f"Archive SHA-256: {manifest.archive_sha256}",
            f"Binary SHA-256: {actual_sha256}",
        )
        if not all(line in notice_text for line in expected_lines):
            return False, ""

    if verify_lgpl:
        try:
            verify_lgpl_binary(output_path)
        except FfmpegFetchError:
            return False, ""

    return True, actual_sha256


def fetch_and_install_ffmpeg(
    manifest: FfmpegManifest,
    output_path: Path,
    *,
    local_archive: Path | None = None,
    verify_lgpl: bool = False,
    skip_download_if_valid: bool = False,
) -> str:
    """按清单获取、校验并原子落盘 FFmpeg sidecar，返回最终二进制 SHA-256。"""
    if output_path.is_symlink():
        raise FfmpegFetchError(f"目标输出路径为符号链接，已拒绝覆盖：{output_path}")
    if output_path.exists() and output_path.is_dir():
        raise FfmpegFetchError(f"目标输出路径为目录，已拒绝覆盖：{output_path}")

    output_path.parent.mkdir(parents=True, exist_ok=True)
    notice_path = output_path.parent / NOTICE_FILENAME

    if skip_download_if_valid:
        valid, existing_sha256 = _existing_output_is_valid(
            output_path, notice_path, manifest, verify_lgpl
        )
        if valid:
            if not notice_path.is_file():
                _write_notice_atomic(notice_path, _render_notice_text(manifest, existing_sha256))
            return existing_sha256

    downloaded_zip: Path | None = None
    staging_bin: Path | None = None
    try:
        if local_archive is not None:
            if not local_archive.is_file():
                raise FfmpegFetchError(f"本地压缩包不存在：{local_archive}")
            actual_archive_sha256 = compute_file_sha256(local_archive).lower()
            if actual_archive_sha256 != manifest.archive_sha256.lower():
                raise FfmpegFetchError(
                    f"本地压缩包 SHA-256 校验失败：期望 {manifest.archive_sha256.lower()}，实际 {actual_archive_sha256}"
                )
            archive_to_extract = local_archive
        else:
            downloaded_zip = _download_archive_streaming(
                manifest.download_url, output_path.parent, manifest.archive_sha256
            )
            archive_to_extract = downloaded_zip

        staging_bin, actual_bin_sha256 = _extract_member_safely(
            archive_to_extract,
            manifest.binary_member_suffix,
            output_path.parent,
            output_path.suffix,
        )

        if manifest.binary_sha256 and actual_bin_sha256 != manifest.binary_sha256.lower():
            raise FfmpegFetchError(
                f"FFmpeg 二进制 SHA-256 校验失败：期望 {manifest.binary_sha256.lower()}，实际 {actual_bin_sha256}"
            )

        if verify_lgpl:
            verify_lgpl_binary(staging_bin)

        os.replace(staging_bin, output_path)
        staging_bin = None

        _write_notice_atomic(notice_path, _render_notice_text(manifest, actual_bin_sha256))
        return actual_bin_sha256
    finally:
        _safe_unlink(staging_bin)
        _safe_unlink(downloaded_zip)


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="ChatFolio CI 构建期 LGPL FFmpeg 清单校验与安全获取工具"
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=_default_manifest_path(),
        help="FFmpeg 清单 JSON 路径（默认 scripts/ci/ffmpeg-manifest.json）",
    )
    parser.add_argument(
        "--verify-manifest",
        action="store_true",
        help="仅执行离线清单校验，不发起网络下载或修改输出目录",
    )
    parser.add_argument(
        "--local-archive",
        type=Path,
        default=None,
        help="使用本地 ZIP 压缩包提取（仍强制校验 archive_sha256）",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="输出可执行文件路径（默认仓库根目录下清单中的 output_rel_path）",
    )
    parser.add_argument(
        "--verify-lgpl",
        action="store_true",
        help="校验输出二进制的 -buildconf（拒绝 GPL/nonfree）及 hevc 解码器与 mjpeg/png 编码器",
    )
    parser.add_argument(
        "--skip-download-if-valid",
        action="store_true",
        help="若目标文件已存在且校验有效则跳过重新下载与提取",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        manifest = load_and_verify_manifest(args.manifest)
        if args.verify_manifest:
            print(
                f"FFmpeg manifest OK: {manifest.source_repo}@{manifest.release_tag} "
                f"({manifest.asset_name}, license={manifest.license}, "
                f"sha256={manifest.archive_sha256[:12]}...)"
            )
            return 0

        repo_root = _default_repo_root()
        output_path = (
            args.output.resolve()
            if args.output is not None
            else (repo_root / manifest.output_rel_path).resolve()
        )
        binary_sha256 = fetch_and_install_ffmpeg(
            manifest,
            output_path,
            local_archive=args.local_archive,
            verify_lgpl=args.verify_lgpl,
            skip_download_if_valid=args.skip_download_if_valid,
        )
        print(
            f"FFmpeg sidecar ready: {output_path} "
            f"(tag={manifest.release_tag}, sha256={binary_sha256[:12]}...)"
        )
        return 0
    except FfmpegFetchError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
