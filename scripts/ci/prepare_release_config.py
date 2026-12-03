#!/usr/bin/env python3
"""生成 Tauri 发布构建期临时叠加配置 JSON（不修改基础 src-tauri/tauri.conf.json）。

仅依赖 Python 3 标准库：
- 支持 `--flavor full|lite`（默认 `full`）：
  - `full`：注入 `bundle.externalBin = ["binaries/ffmpeg"]` 与 `bundle.targets = ["nsis"]`；
  - `lite`：仅注入 `bundle.targets = ["nsis"]`（不含 `externalBin`）。
- 当传入合法非空 `--updater-pubkey` 与 `--endpoints` 时，叠加 `bundle.createUpdaterArtifacts = true`
  及 `plugins.updater.{pubkey, endpoints}`。
- 拒绝占位符公钥、私钥块头、非 HTTPS 端点与带凭据端点 URL。
"""

from __future__ import annotations

import argparse
import base64
import json
import os
from pathlib import Path
import secrets
import sys
from typing import Any, Sequence
import urllib.parse


PLACEHOLDER_TOKENS = ("REPLACE_ME", "YOUR_", "PLACEHOLDER", "TODO", "<", ">")
PRIVATE_KEY_MARKERS = ("-----BEGIN ", "ENCRYPTED PRIVATE KEY", "untrusted comment: minisign encrypted secret key")


class ReleaseConfigError(RuntimeError):
    """生成发布叠加配置失败。"""


def validate_updater_pubkey(pubkey: str) -> str:
    cleaned = pubkey.strip()
    if not cleaned:
        raise ReleaseConfigError("`--updater-pubkey` 不能为空")
    upper = cleaned.upper()
    if any(token in upper for token in PLACEHOLDER_TOKENS):
        raise ReleaseConfigError("`--updater-pubkey` 包含禁止的占位符文本")
    if any(marker.lower() in cleaned.lower() for marker in PRIVATE_KEY_MARKERS):
        raise ReleaseConfigError("`--updater-pubkey` 疑似包含私钥内容，严禁将私钥写入配置")
    try:
        decoded = base64.b64decode(cleaned.encode("ascii"), validate=True)
    except (UnicodeEncodeError, ValueError) as exc:
        raise ReleaseConfigError(f"`--updater-pubkey` 不是合法的 Base64 编码：{exc}") from exc
    if len(decoded) < 32:
        raise ReleaseConfigError("`--updater-pubkey` 解码后长度不足，不是合法的 minisign 公钥")
    return cleaned


def validate_updater_endpoints(raw_endpoints: Sequence[str]) -> list[str]:
    endpoints: list[str] = []
    for item in raw_endpoints:
        for part in item.split(","):
            url = part.strip()
            if not url:
                continue
            parsed = urllib.parse.urlparse(url)
            if parsed.scheme.lower() != "https":
                raise ReleaseConfigError(f"更新端点必须使用 https:// 协议：`{url}`")
            if not parsed.hostname:
                raise ReleaseConfigError(f"更新端点缺少有效主机名：`{url}`")
            if parsed.username is not None or parsed.password is not None:
                raise ReleaseConfigError("更新端点严禁包含内嵌账号密码凭据")
            if url not in endpoints:
                endpoints.append(url)
    if not endpoints:
        raise ReleaseConfigError("启用签名更新器时必须至少提供一个有效的 HTTPS `--endpoints`")
    return endpoints


ALLOWED_FLAVORS = ("full", "lite")


def build_release_overlay(
    *,
    flavor: str = "full",
    updater_pubkey: str | None = None,
    endpoints: Sequence[str] = (),
    require_updater: bool = False,
) -> dict[str, Any]:
    flavor_clean = flavor.strip().lower()
    if flavor_clean not in ALLOWED_FLAVORS:
        raise ReleaseConfigError(f"不支持的构建变体 `{flavor}`，仅允许 full 或 lite")

    pubkey_clean = (updater_pubkey or "").strip()
    raw_endpoints = [ep.strip() for ep in endpoints if ep and ep.strip()]

    has_pubkey = bool(pubkey_clean)
    has_endpoints = bool(raw_endpoints)

    if require_updater and (not has_pubkey or not has_endpoints):
        raise ReleaseConfigError("已启用 `--require-updater`，必须同时提供 `--updater-pubkey` 与 `--endpoints`")

    if has_pubkey != has_endpoints:
        raise ReleaseConfigError("`--updater-pubkey` 与 `--endpoints` 必须同时提供或同时省略")

    bundle_overlay: dict[str, Any] = {
        "targets": ["nsis"],
    }
    if flavor_clean == "full":
        bundle_overlay["externalBin"] = ["binaries/ffmpeg"]

    overlay: dict[str, Any] = {
        "bundle": bundle_overlay,
    }

    if has_pubkey and has_endpoints:
        valid_pubkey = validate_updater_pubkey(pubkey_clean)
        valid_endpoints = validate_updater_endpoints(raw_endpoints)
        overlay["bundle"]["createUpdaterArtifacts"] = True
        overlay["plugins"] = {
            "updater": {
                "pubkey": valid_pubkey,
                "endpoints": valid_endpoints,
            }
        }

    return overlay


def write_overlay_atomic(output_path: Path, overlay: dict[str, Any]) -> None:
    if output_path.is_symlink():
        raise ReleaseConfigError(f"拒绝覆盖符号链接输出路径：{output_path}")
    if output_path.exists() and output_path.is_dir():
        raise ReleaseConfigError(f"输出路径为目录，拒绝写入：{output_path}")

    output_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = output_path.parent / f".release-overlay-{os.getpid()}-{secrets.token_hex(6)}.json.tmp"
    try:
        content = json.dumps(overlay, ensure_ascii=False, indent=2) + "\n"
        tmp_path.write_text(content, encoding="utf-8", newline="\n")
        os.replace(tmp_path, output_path)
    except OSError as exc:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise ReleaseConfigError(f"写入叠加配置失败（{output_path}）：{exc}") from exc


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="生成 ChatFolio 发布期 Tauri 叠加配置 JSON")
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="输出的临时叠加配置 JSON 路径（不可指向基础 src-tauri/tauri.conf.json）",
    )
    parser.add_argument(
        "--updater-pubkey",
        default="",
        help="可选：minisign 公钥（Base64），与 --endpoints 成对提供时启用签名更新产物",
    )
    parser.add_argument(
        "--endpoints",
        action="append",
        default=[],
        help="可选：HTTPS 更新元数据端点（可重复传参或逗号分隔）",
    )
    parser.add_argument(
        "--flavor",
        choices=ALLOWED_FLAVORS,
        default="full",
        help="发布构建变体：full（默认含 FFmpeg sidecar）或 lite（纯净版不含 FFmpeg）",
    )
    parser.add_argument(
        "--require-updater",
        action="store_true",
        help="强制要求注入合法的 updater 公钥与 HTTPS 端点",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        output_resolved = args.output.resolve()
        if output_resolved.name.lower() == "tauri.conf.json":
            raise ReleaseConfigError("严禁将叠加配置直接覆盖写入基础 `tauri.conf.json`")
        overlay = build_release_overlay(
            flavor=args.flavor,
            updater_pubkey=args.updater_pubkey,
            endpoints=args.endpoints,
            require_updater=args.require_updater,
        )
        write_overlay_atomic(output_resolved, overlay)
        updater_enabled = "plugins" in overlay
        external_bin = "binaries/ffmpeg" if args.flavor == "full" else "none"
        print(
            f"Release overlay generated: {output_resolved} "
            f"(flavor={args.flavor}, externalBin={external_bin}, targets=nsis, updater={updater_enabled})"
        )
        return 0
    except ReleaseConfigError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
