#!/usr/bin/env python3
"""公开首发前仓库与发布产物脱敏与完整性双重门禁脚本。

仅依赖 Python 3 标准库，支持两种模式：
1. `--repo-only`（接入常规 CI）：
   - 校验根 `Cargo.toml`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`、`package.json` 版本号四方一致；
   - 复核基础 `src-tauri/tauri.conf.json` 不含硬编码 `externalBin` 或 `createUpdaterArtifacts`；
   - 复核 `THIRD_PARTY_NOTICES.md`、`docs/release.md`、`LICENSE` 存在且无真实 `wxid` / 私钥泄露；
   - 复核 `scripts/ci/ffmpeg-manifest.json` 合法。
2. `--dist-dir <dir>`（接入发布流水线）：
   - 执行上述全部 `--repo-only` 检查（如指定 `--tag` 同步核验版本号）；
   - 遍历 `dist-dir` 与解压校验其中每个 Portable ZIP：拦截禁用扩展名/敏感目录、zip-slip、符号链接与真实 `wxid` / 私钥泄露；
   - 核验 Portable ZIP 必含 `MemoTrace.exe`、`ffmpeg.exe`、`.memotrace-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt`；
   - 复算并全量核对 `SHA256SUMS.txt`；
   - 校验存在的 `latest.json`（`--require-updater` 时强制存在）结构、HTTPS URL 与对应安装包存在性。
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
import tomllib
from typing import Any, Sequence
import urllib.parse
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_redlines as redlines  # noqa: E402
import fetch_ffmpeg as ffmpeg_fetcher  # noqa: E402


REQUIRED_PORTABLE_MEMBERS = frozenset({
    "MemoTrace.exe",
    "ffmpeg.exe",
    ".memotrace-portable",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_FFMPEG_LGPL.txt",
    "README-PORTABLE.txt",
})

FORBIDDEN_DIST_EXTENSIONS = (
    ".db",
    ".db-wal",
    ".db-shm",
    ".sqlite",
    ".sqlite3",
    ".dat",
    ".silk",
    ".amr",
    ".dpapi",
    ".key",
    ".pem",
    ".p12",
    ".pfx",
)

FORBIDDEN_DIST_NAMES = frozenset({
    "xwechat_files",
    "kvcomm",
    "db_storage",
    "config.json",
    "manifest.json",
    "fts.db",
    "vault.dpapi",
    ".env",
})

TEXT_SCAN_EXTS = frozenset({
    ".txt",
    ".md",
    ".json",
    ".sig",
    ".yml",
    ".yaml",
    ".toml",
    ".ini",
    ".cfg",
})

TEXT_SCAN_EXACT_NAMES = frozenset({
    "LICENSE",
    ".memotrace-portable",
})

SHA256_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})  ([^\r\n/\\]+)$")
DRIVE_PREFIX_RE = re.compile(r"^[A-Za-z]:")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")
STREAM_CHUNK_BYTES = 64 * 1024


def _default_repo_root() -> Path:
    cwd = Path.cwd()
    if (cwd / "Cargo.toml").is_file() and (cwd / "src-tauri").is_dir():
        return cwd
    return Path(__file__).resolve().parents[2]


def _compute_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def _scan_text_violations(text: str, location: str, violations: list[str]) -> None:
    for lineno, line in enumerate(text.splitlines(), 1):
        if redlines.PRIVATE_KEY_RE.search(line):
            violations.append(f"{location}:{lineno}: [private-key] 检测到私钥块头")
        for match in redlines.REAL_WXID_RE.finditer(line):
            token = match.group(0)
            if not redlines.SYNTHETIC_WXID_PREFIX_RE.match(token):
                violations.append(f"{location}:{lineno}: [real-wxid] 检测到疑似真实 wxid `{token}`")
        if redlines.PERSONAL_XWECHAT_PATH_RE.search(line):
            violations.append(f"{location}:{lineno}: [personal-path] 检测到个人 xwechat_files 路径")


def _check_forbidden_path_parts(parts: Sequence[str], location: str, violations: list[str]) -> None:
    for part in parts:
        lower = part.lower()
        if lower in FORBIDDEN_DIST_NAMES or lower.startswith(".env."):
            violations.append(f"{location}: [forbidden-name] 禁止包含敏感文件或目录 `{part}`")
        if lower.startswith("key_") and lower.endswith(".statistic"):
            violations.append(f"{location}: [forbidden-name] 禁止包含微信统计文件 `{part}`")
        for ext in FORBIDDEN_DIST_EXTENSIONS:
            if lower.endswith(ext):
                violations.append(f"{location}: [forbidden-ext] 禁止包含敏感扩展名 `{ext}`（{part}）")


def verify_repo(
    repo_root: Path,
    *,
    tag: str | None = None,
    allow_prerelease_tag: bool = False,
) -> tuple[list[str], str | None]:
    """执行 `--repo-only` 全部检查，返回 `(violations, resolved_version)`。"""
    violations: list[str] = []
    versions: dict[str, str] = {}

    # 1. 四方版本号一致性：Cargo.toml（workspace）、src-tauri/Cargo.toml、src-tauri/tauri.conf.json、package.json
    root_cargo_toml_path = repo_root / "Cargo.toml"
    if not root_cargo_toml_path.is_file():
        violations.append("Cargo.toml: [missing] 文件不存在")
    else:
        try:
            root_cargo_data = tomllib.loads(root_cargo_toml_path.read_text(encoding="utf-8"))
            ver = root_cargo_data.get("workspace", {}).get("package", {}).get("version")
            if isinstance(ver, str) and SEMVER_RE.match(ver.strip()):
                versions["Cargo.toml"] = ver.strip()
            else:
                violations.append(
                    f"Cargo.toml: [version] [workspace.package].version 缺失或格式非法：{ver!r}"
                )
        except (OSError, tomllib.TOMLDecodeError) as exc:
            violations.append(f"Cargo.toml: [parse] 解析失败：{exc}")

    cargo_toml_path = repo_root / "src-tauri" / "Cargo.toml"
    if not cargo_toml_path.is_file():
        violations.append("src-tauri/Cargo.toml: [missing] 文件不存在")
    else:
        try:
            cargo_data = tomllib.loads(cargo_toml_path.read_text(encoding="utf-8"))
            ver = cargo_data.get("package", {}).get("version")
            if isinstance(ver, str) and SEMVER_RE.match(ver.strip()):
                versions["src-tauri/Cargo.toml"] = ver.strip()
            else:
                violations.append(f"src-tauri/Cargo.toml: [version] 版本号缺失或格式非法：{ver!r}")
        except (OSError, tomllib.TOMLDecodeError) as exc:
            violations.append(f"src-tauri/Cargo.toml: [parse] 解析失败：{exc}")

    tauri_conf_path = repo_root / "src-tauri" / "tauri.conf.json"
    if not tauri_conf_path.is_file():
        violations.append("src-tauri/tauri.conf.json: [missing] 文件不存在")
    else:
        try:
            tauri_data = json.loads(tauri_conf_path.read_text(encoding="utf-8"))
            ver = tauri_data.get("version")
            if isinstance(ver, str) and SEMVER_RE.match(ver.strip()):
                versions["src-tauri/tauri.conf.json"] = ver.strip()
            else:
                violations.append(f"src-tauri/tauri.conf.json: [version] 版本号缺失或格式非法：{ver!r}")

            bundle = tauri_data.get("bundle")
            if isinstance(bundle, dict):
                if "externalBin" in bundle:
                    violations.append(
                        "src-tauri/tauri.conf.json: [base-config] 基础配置禁止硬编码 `bundle.externalBin`（应隔离在叠加配置中）"
                    )
                if "createUpdaterArtifacts" in bundle:
                    violations.append(
                        "src-tauri/tauri.conf.json: [base-config] 基础配置禁止硬编码 `bundle.createUpdaterArtifacts`"
                    )
        except (OSError, json.JSONDecodeError) as exc:
            violations.append(f"src-tauri/tauri.conf.json: [parse] 解析失败：{exc}")

    pkg_json_path = repo_root / "package.json"
    if not pkg_json_path.is_file():
        violations.append("package.json: [missing] 文件不存在")
    else:
        try:
            pkg_data = json.loads(pkg_json_path.read_text(encoding="utf-8"))
            ver = pkg_data.get("version")
            if isinstance(ver, str) and SEMVER_RE.match(ver.strip()):
                versions["package.json"] = ver.strip()
            else:
                violations.append(f"package.json: [version] 版本号缺失或格式非法：{ver!r}")
        except (OSError, json.JSONDecodeError) as exc:
            violations.append(f"package.json: [parse] 解析失败：{exc}")

    resolved_version: str | None = None
    unique_versions = set(versions.values())
    if len(versions) == 4 and len(unique_versions) == 1:
        resolved_version = next(iter(unique_versions))
    elif len(unique_versions) > 1:
        summary = ", ".join(f"{k}={v}" for k, v in sorted(versions.items()))
        violations.append(f"version-mismatch: [version] 四方版本号不一致（{summary}）")

    if tag:
        expected = tag.strip().lstrip("v")
        if not SEMVER_RE.match(expected):
            violations.append(
                f"tag-mismatch: [version] 发布 tag `{tag}` 不是合法 SemVer 格式"
            )
        elif resolved_version:
            exact_match = expected == resolved_version
            prerelease_match = (
                allow_prerelease_tag
                and "-" not in resolved_version
                and expected.startswith(f"{resolved_version}-")
            )
            if not (exact_match or prerelease_match):
                violations.append(
                    f"tag-mismatch: [version] 发布 tag `{tag}` 与仓库版本 `{resolved_version}` 不一致"
                )

    # 2. 必需公开合规与发版文档存在且无敏感泄露
    required_docs = (
        "LICENSE",
        "THIRD_PARTY_NOTICES.md",
        "docs/release.md",
    )
    for rel in required_docs:
        full = repo_root / rel
        if not full.is_file() or full.stat().st_size == 0:
            violations.append(f"{rel}: [missing-doc] 必需文档不存在或为空")
            continue
        _scan_text_violations(full.read_text(encoding="utf-8"), rel, violations)

    for optional_doc in ("README.md", "docs/architecture.md"):
        full = repo_root / optional_doc
        if full.is_file():
            _scan_text_violations(full.read_text(encoding="utf-8"), optional_doc, violations)

    # 3. 复核 FFmpeg 不可变 LGPL 清单
    manifest_path = repo_root / "scripts" / "ci" / "ffmpeg-manifest.json"
    try:
        ffmpeg_fetcher.load_and_verify_manifest(manifest_path)
    except ffmpeg_fetcher.FfmpegFetchError as exc:
        violations.append(f"scripts/ci/ffmpeg-manifest.json: [ffmpeg-manifest] {exc}")

    return violations, resolved_version


def _verify_portable_zip(zip_path: Path, violations: list[str]) -> None:
    rel_label = zip_path.name
    try:
        with zipfile.ZipFile(zip_path, "r") as zf:
            infos = zf.infolist()
            if not infos:
                violations.append(f"{rel_label}: [empty-zip] Portable ZIP 为空")
                return

            seen_files: set[str] = set()
            for info in infos:
                mode = (info.external_attr >> 16) & 0o170000
                if mode == stat.S_IFLNK:
                    violations.append(f"{rel_label}: [zip-symlink] 包含禁止的符号链接成员 `{info.filename}`")
                    continue

                raw_name = info.filename
                if not raw_name or "\x00" in raw_name or raw_name.startswith(("/", "\\")):
                    violations.append(f"{rel_label}: [zip-slip] 包含非法绝对/空路径成员 `{raw_name}`")
                    continue

                norm = raw_name.replace("\\", "/")
                if DRIVE_PREFIX_RE.match(norm) or ":" in norm:
                    violations.append(f"{rel_label}: [zip-slip] 包含盘符路径成员 `{raw_name}`")
                    continue

                parts = [p for p in norm.split("/") if p]
                if any(p == ".." for p in parts):
                    violations.append(f"{rel_label}: [zip-slip] 包含 `..` 路径穿越成员 `{raw_name}`")
                    continue

                _check_forbidden_path_parts(parts, f"{rel_label}!{norm}", violations)

                if info.is_dir():
                    continue

                if info.file_size == 0:
                    violations.append(f"{rel_label}!{norm}: [empty-member] ZIP 成员为空文件")

                seen_files.add(norm)

                leaf = parts[-1] if parts else norm
                suffix = Path(leaf).suffix.lower()
                if leaf in TEXT_SCAN_EXACT_NAMES or suffix in TEXT_SCAN_EXTS:
                    raw_bytes = zf.read(info)
                    if b"\x00" not in raw_bytes:
                        _scan_text_violations(
                            raw_bytes.decode("utf-8", errors="ignore"),
                            f"{rel_label}!{norm}",
                            violations,
                        )

            missing = sorted(REQUIRED_PORTABLE_MEMBERS - seen_files)
            if missing:
                violations.append(
                    f"{rel_label}: [missing-portable-member] Portable ZIP 顶层缺少必需文件：{', '.join(missing)}"
                )
    except (zipfile.BadZipFile, OSError) as exc:
        violations.append(f"{rel_label}: [bad-zip] 无法读取或解压 Portable ZIP：{exc}")


def _verify_sha256sums(dist_dir: Path, violations: list[str]) -> None:
    sums_path = dist_dir / "SHA256SUMS.txt"
    if not sums_path.is_file():
        violations.append("SHA256SUMS.txt: [missing] 发布目录缺少 SHA256SUMS.txt")
        return

    recorded: dict[str, str] = {}
    lines = sums_path.read_text(encoding="utf-8").splitlines()
    if not lines:
        violations.append("SHA256SUMS.txt: [empty] SHA256SUMS.txt 不能为空")
        return

    for lineno, line in enumerate(lines, 1):
        match = SHA256_LINE_RE.match(line)
        if not match:
            violations.append(f"SHA256SUMS.txt:{lineno}: [format] 行格式非法，应为 `<64-hex>  <filename>`")
            continue
        expected_hex, filename = match.group(1).lower(), match.group(2)
        if filename in (".", "..") or ".." in filename:
            violations.append(f"SHA256SUMS.txt:{lineno}: [unsafe-name] 文件名非法 `{filename}`")
            continue
        if filename in recorded:
            violations.append(f"SHA256SUMS.txt:{lineno}: [duplicate] 重复记录文件 `{filename}`")
            continue
        recorded[filename] = expected_hex
        target = dist_dir / filename
        if not target.is_file() or target.is_symlink():
            violations.append(f"SHA256SUMS.txt:{lineno}: [missing-target] 引用文件不存在或为符号链接 `{filename}`")
            continue
        actual_hex = _compute_sha256(target).lower()
        if actual_hex != expected_hex:
            violations.append(
                f"SHA256SUMS.txt:{lineno}: [hash-mismatch] `{filename}` SHA-256 不一致（期望 {expected_hex}，实际 {actual_hex}）"
            )

    # 校验顶层全部非临时产物文件均已被覆盖
    for item in sorted(dist_dir.iterdir(), key=lambda p: p.name):
        if item.name == "SHA256SUMS.txt" or item.name.startswith(".") or item.name.endswith(".tmp"):
            continue
        if item.is_file() and item.name not in recorded:
            violations.append(
                f"SHA256SUMS.txt: [uncovered-artifact] 发布文件 `{item.name}` 未登记在 SHA256SUMS.txt 中"
            )


def _verify_latest_json(
    dist_dir: Path,
    *,
    expected_version: str | None,
    require_updater: bool,
    violations: list[str],
) -> None:
    latest_path = dist_dir / "latest.json"
    if not latest_path.is_file():
        if require_updater:
            violations.append("latest.json: [missing] 已要求 `--require-updater` 但缺少 latest.json")
        return

    try:
        data: Any = json.loads(latest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        violations.append(f"latest.json: [parse] JSON 解析失败：{exc}")
        return

    if not isinstance(data, dict):
        violations.append("latest.json: [schema] 根节点必须为 JSON 对象")
        return

    ver = data.get("version")
    if not isinstance(ver, str) or not ver.strip():
        violations.append("latest.json: [schema] 缺少非空 `version`")
    elif expected_version and ver.strip().lstrip("v") != expected_version:
        violations.append(
            f"latest.json: [version] `version={ver}` 与期望版本 `{expected_version}` 不一致"
        )

    pub_date = data.get("pub_date")
    if not isinstance(pub_date, str) or not pub_date.strip():
        violations.append("latest.json: [schema] 缺少非空 `pub_date`")

    notes = data.get("notes")
    if not isinstance(notes, str):
        violations.append("latest.json: [schema] `notes` 必须为字符串")
    else:
        _scan_text_violations(notes, "latest.json#notes", violations)

    platforms = data.get("platforms")
    win = platforms.get("windows-x86_64") if isinstance(platforms, dict) else None
    if not isinstance(win, dict):
        violations.append("latest.json: [schema] 缺少 `platforms.windows-x86_64` 对象")
        return

    sig = win.get("signature")
    if not isinstance(sig, str) or not sig.strip():
        violations.append("latest.json: [schema] `platforms.windows-x86_64.signature` 不能为空")
    else:
        _scan_text_violations(sig, "latest.json#signature", violations)

    url = win.get("url")
    if not isinstance(url, str) or not url.strip():
        violations.append("latest.json: [schema] `platforms.windows-x86_64.url` 不能为空")
        return

    parsed = urllib.parse.urlparse(url.strip())
    if parsed.scheme.lower() != "https" or not parsed.hostname:
        violations.append(f"latest.json: [url] 下载地址必须为有效 https:// 链接：`{url}`")
    if parsed.username is not None or parsed.password is not None:
        violations.append("latest.json: [url] 下载地址严禁包含账号密码凭据")

    target_name = urllib.parse.unquote(Path(parsed.path).name)
    dist_filenames = {
        p.name for p in dist_dir.iterdir() if p.is_file()
    }
    if not target_name or target_name not in dist_filenames:
        violations.append(
            f"latest.json: [missing-target] URL 指向的安装包 `{target_name}` 在发布目录中不存在"
        )


def verify_dist_dir(
    repo_root: Path,
    dist_dir: Path,
    *,
    tag: str | None = None,
    require_updater: bool = False,
    allow_prerelease_tag: bool = False,
) -> list[str]:
    violations, resolved_version = verify_repo(
        repo_root,
        tag=tag,
        allow_prerelease_tag=allow_prerelease_tag,
    )
    if not dist_dir.is_dir():
        violations.append(f"{dist_dir}: [missing-dist] 发布目录不存在")
        return violations

    zip_files: list[Path] = []
    all_items = sorted(dist_dir.rglob("*"), key=lambda p: p.as_posix())
    if not all_items:
        violations.append(f"{dist_dir}: [empty-dist] 发布目录为空")
        return violations

    for item in all_items:
        rel = item.relative_to(dist_dir).as_posix()
        if item.is_symlink():
            violations.append(f"{rel}: [symlink] 发布目录禁止包含符号链接")
            continue

        _check_forbidden_path_parts(item.relative_to(dist_dir).parts, rel, violations)

        if not item.is_file():
            continue

        suffix = item.suffix.lower()
        if suffix == ".zip":
            zip_files.append(item)
        elif item.name in TEXT_SCAN_EXACT_NAMES or suffix in TEXT_SCAN_EXTS:
            raw_bytes = item.read_bytes()
            if b"\x00" not in raw_bytes:
                _scan_text_violations(raw_bytes.decode("utf-8", errors="ignore"), rel, violations)

    if not zip_files:
        violations.append("dist-dir: [missing-portable-zip] 未找到任何 Portable ZIP 产物")
    else:
        for zpath in zip_files:
            _verify_portable_zip(zpath, violations)

    _verify_sha256sums(dist_dir, violations)
    if allow_prerelease_tag and resolved_version:
        expected_version = resolved_version
    else:
        expected_version = tag.strip().lstrip("v") if tag else resolved_version
    _verify_latest_json(
        dist_dir,
        expected_version=expected_version,
        require_updater=require_updater,
        violations=violations,
    )
    return violations


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="MemoTrace 公开首发脱敏与完整性核验脚本")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=None,
        help="仓库根目录（默认自动推导）",
    )
    parser.add_argument(
        "--repo-only",
        action="store_true",
        help="仅核验仓库版本一致性、基础配置守卫与公开合规文档（适用于常规 CI）",
    )
    parser.add_argument(
        "--dist-dir",
        type=Path,
        default=None,
        help="待核验的发布产物目录（含 NSIS、Portable ZIP、SHA256SUMS.txt 与可选 latest.json）",
    )
    parser.add_argument("--tag", default=None, help="可选：发布 Git tag（如 v0.1.0）")
    parser.add_argument(
        "--allow-prerelease-tag",
        action="store_true",
        help="允许合法预发布 tag（如 v0.1.0-rc.1）匹配正式仓库版本（如 0.1.0）",
    )
    parser.add_argument(
        "--require-updater",
        action="store_true",
        help="在 --dist-dir 模式下强制要求存在合法 latest.json",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    repo_root = (args.repo_root or _default_repo_root()).resolve()

    if not args.repo_only and args.dist_dir is None:
        print("ERROR: 必须指定 `--repo-only` 或 `--dist-dir <dir>`", file=sys.stderr)
        return 2

    if args.dist_dir is not None:
        violations = verify_dist_dir(
            repo_root,
            args.dist_dir.resolve(),
            tag=args.tag,
            require_updater=args.require_updater,
            allow_prerelease_tag=args.allow_prerelease_tag,
        )
        mode = f"dist-dir ({args.dist_dir})"
    else:
        violations, _ver = verify_repo(
            repo_root,
            tag=args.tag,
            allow_prerelease_tag=args.allow_prerelease_tag,
        )
        mode = "repo-only"

    if violations:
        print(f"Release bundle verification FAILED ({mode}) with {len(violations)} issue(s):", file=sys.stderr)
        for item in violations:
            print(f"  - {item}", file=sys.stderr)
        return 1

    print(f"Release bundle verification PASSED ({mode}) at {repo_root}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
