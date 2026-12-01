#!/usr/bin/env python3
"""生成 GitHub Release 中文发布说明与 Tauri updater 精简更新摘要。

仅依赖 Python 3 标准库，与同目录 `audit_redlines` 复用隐私与私钥静态扫描规则：
1. 若存在 `<notes_dir>/<tag>.md`，优先使用该手写版本说明作为主体；
2. 否则自动汇总上一个 tag 至今的提交记录，按 Conventional Commits 前缀分类；
3. 自动追加下载形态对比、MPL-2.0 与对应源码指引、使用边界与 Full Changelog；
4. 支持通过 `--updater-notes-out` 输出给 `latest.json` 使用的精简纯文本摘要（<= 1200 字符）。
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from typing import Sequence

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_redlines as redlines  # noqa: E402


SEMVER_STABLE_TAG_RE = re.compile(r"^v\d+\.\d+\.\d+$")
SEMVER_ANY_TAG_RE = re.compile(r"^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")
CONVENTIONAL_SUBJECT_RE = re.compile(
    r"^(?P<kind>[A-Za-z]+)(?:\((?P<scope>[^)]+)\))?(?P<breaking>!)?:\s*(?P<desc>.+)$"
)
MD_LINK_RE = re.compile(r"\[([^\]]+)\]\([^)]+\)")
MD_CODE_RE = re.compile(r"`([^`]+)`")
MD_BOLD_RE = re.compile(r"\*\*([^*]+)\*\*")
DEFAULT_MAX_UPDATER_CHARS = 1200


class ReleaseNotesError(RuntimeError):
    """生成发布说明过程中的受控错误。"""


def _scan_text_clean(content: str, label: str) -> None:
    for lineno, line in enumerate(content.splitlines(), 1):
        if redlines.PRIVATE_KEY_RE.search(line):
            raise ReleaseNotesError(f"{label}:{lineno} 检测到私钥块头，严禁写入发布说明")
        for match in redlines.REAL_WXID_RE.finditer(line):
            token = match.group(0)
            if not redlines.SYNTHETIC_WXID_PREFIX_RE.match(token):
                raise ReleaseNotesError(f"{label}:{lineno} 检测到疑似真实 wxid `{token}`")
        if redlines.PERSONAL_XWECHAT_PATH_RE.search(line):
            raise ReleaseNotesError(f"{label}:{lineno} 检测到含个人路径的 xwechat_files 文本")


def _write_text_atomic(target: Path, content: str) -> None:
    if target.is_symlink():
        raise ReleaseNotesError(f"拒绝覆盖符号链接：{target}")
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = target.parent / f".notes-{os.getpid()}-{secrets.token_hex(6)}.tmp"
    try:
        tmp_path.write_text(content, encoding="utf-8", newline="\n")
        os.replace(tmp_path, target)
    except OSError as exc:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise ReleaseNotesError(f"写入发布说明失败（{target}）：{exc}") from exc


def _run_git(repo_root: Path, args: Sequence[str]) -> str | None:
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo_root), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError:
        return None
    if proc.returncode != 0:
        return None
    return proc.stdout


def find_previous_tag(repo_root: Path, current_tag: str, *, is_prerelease: bool) -> str | None:
    """查找当前提交历史中紧邻的上一个版本 tag（正式版优先匹配上一个稳定 SemVer tag）。"""
    raw = _run_git(repo_root, ("tag", "--merged", "HEAD", "--sort=-creatordate"))
    if not raw:
        return None

    candidates = [line.strip() for line in raw.splitlines() if line.strip() and line.strip() != current_tag]
    if not is_prerelease:
        for tag in candidates:
            if SEMVER_STABLE_TAG_RE.match(tag):
                return tag
    for tag in candidates:
        if SEMVER_ANY_TAG_RE.match(tag):
            return tag
    return None


def _parse_commit_lines(raw: str) -> list[tuple[str, str]]:
    commits: list[tuple[str, str]] = []
    for line in raw.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if "\t" in stripped:
            sha, subject = stripped.split("\t", 1)
        else:
            sha, subject = "", stripped
        subject = subject.strip()
        if not subject:
            continue
        commits.append((sha.strip(), subject))
    return commits


def collect_commits(
    repo_root: Path,
    prev_tag: str | None,
    commits_file: Path | None = None,
) -> list[tuple[str, str]]:
    """收集用于自动分组的提交记录，对浅克隆容错。"""
    if commits_file is not None:
        if not commits_file.is_file():
            raise ReleaseNotesError(f"`--commits-file` 不存在：{commits_file}")
        return _parse_commit_lines(commits_file.read_text(encoding="utf-8"))

    rev_range = f"{prev_tag}..HEAD" if prev_tag else "HEAD"
    raw = _run_git(
        repo_root,
        ("log", "--no-merges", "--max-count=40", "--format=%h%x09%s", rev_range),
    )
    if raw is None and prev_tag:
        # 浅克隆场景可能缺少 prev_tag 历史对象，安全降级到当前 HEAD 可见提交
        raw = _run_git(
            repo_root,
            ("log", "--no-merges", "--max-count=30", "--format=%h%x09%s", "HEAD"),
        )
    if not raw:
        return []
    return _parse_commit_lines(raw)


def _strip_leading_h1(markdown: str) -> str:
    lines = markdown.lstrip("\ufeff").splitlines()
    while lines and not lines[0].strip():
        lines.pop(0)
    if lines and lines[0].lstrip().startswith("# "):
        lines.pop(0)
        while lines and not lines[0].strip():
            lines.pop(0)
    return "\n".join(lines).strip()


def _is_noise_commit(subject: str) -> bool:
    lower = subject.lower()
    if lower.startswith("merge "):
        return True
    if "[imgbot]" in lower:
        return True
    return False


def format_auto_changelog(commits: Sequence[tuple[str, str]]) -> str:
    """按 Conventional Commits 前缀自动分组生成中文变更摘要。"""
    groups: dict[str, list[str]] = {
        "feat": [],
        "fix": [],
        "perf": [],
        "other": [],
    }
    for sha, subject in commits:
        if _is_noise_commit(subject):
            continue
        match = CONVENTIONAL_SUBJECT_RE.match(subject)
        if match:
            kind = match.group("kind").lower()
            scope = match.group("scope")
            desc = match.group("desc").strip()
            prefix = f"**{scope}**：" if scope else ""
            bullet = f"- {prefix}{desc}"
            if sha:
                bullet += f"（`{sha}`）"
            if kind == "feat":
                groups["feat"].append(bullet)
            elif kind == "fix":
                groups["fix"].append(bullet)
            elif kind in {"perf", "refactor"}:
                groups["perf"].append(bullet)
            else:
                groups["other"].append(bullet)
        else:
            bullet = f"- {subject}"
            if sha:
                bullet += f"（`{sha}`）"
            groups["other"].append(bullet)

    sections: list[str] = []
    headings = (
        ("feat", "### ✨ 新功能"),
        ("fix", "### 🐛 问题修复"),
        ("perf", "### ⚡ 性能与优化"),
        ("other", "### 📝 文档与工程"),
    )
    for key, heading in headings:
        items = groups[key]
        if items:
            sections.append(heading + "\n\n" + "\n".join(items))

    if not sections:
        return "## 本次更新内容\n\n- 常规构建与版本发布。"
    return "## 本次更新内容\n\n" + "\n\n".join(sections)


def _to_plain_updater_notes(
    *,
    tag: str,
    body_markdown: str,
    is_prerelease: bool,
    max_chars: int = DEFAULT_MAX_UPDATER_CHARS,
) -> str:
    """生成适合 Tauri 更新弹窗展示的纯文本精简摘要（<= max_chars）。"""
    lines: list[str] = []
    if is_prerelease:
        lines.append(f"ChatFolio {tag} 预发布体验版（仅限实机验证）")
    else:
        lines.append(f"ChatFolio {tag} 更新内容：")

    for raw_line in body_markdown.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if line.startswith("#"):
            heading = line.lstrip("#").strip()
            if heading and heading not in {"本次更新内容", "更新说明"}:
                lines.append(f"[{heading}]")
            continue
        cleaned = MD_LINK_RE.sub(r"\1", line)
        cleaned = MD_CODE_RE.sub(r"\1", cleaned)
        cleaned = MD_BOLD_RE.sub(r"\1", cleaned).strip()
        if cleaned:
            lines.append(cleaned)

    text = "\n".join(lines).strip()
    if len(text) <= max_chars:
        return text
    return text[: max_chars - 1].rstrip() + "…"


def build_release_notes(
    *,
    tag: str,
    repo: str,
    repo_root: Path,
    signature_status: str = "signed",
    is_prerelease: bool = False,
    notes_dir: Path | None = None,
    prev_tag: str | None = None,
    commits_file: Path | None = None,
) -> tuple[str, str]:
    """构建完整 GitHub Release Markdown 说明与精简 updater 纯文本摘要。"""
    clean_tag = tag.strip()
    if not clean_tag:
        raise ReleaseNotesError("`--tag` 不能为空")
    clean_repo = repo.strip().strip("/")
    if not clean_repo or "/" not in clean_repo:
        raise ReleaseNotesError(f"`--repo` 必须为 `<owner>/<name>` 格式：`{repo}`")

    ver = clean_tag.lstrip("v")
    notes_base = notes_dir if notes_dir is not None else (repo_root / "docs" / "release-notes")
    manual_notes_path = notes_base / f"{clean_tag}.md"

    resolved_prev = (
        prev_tag.strip()
        if prev_tag is not None and prev_tag.strip()
        else find_previous_tag(repo_root, clean_tag, is_prerelease=is_prerelease)
    )

    if manual_notes_path.is_file():
        raw_manual = manual_notes_path.read_text(encoding="utf-8")
        _scan_text_clean(raw_manual, str(manual_notes_path))
        body_markdown = _strip_leading_h1(raw_manual)
        if not body_markdown:
            raise ReleaseNotesError(f"手写版本说明文件为空：{manual_notes_path}")
    else:
        commits = collect_commits(repo_root, resolved_prev, commits_file=commits_file)
        body_markdown = format_auto_changelog(commits)

    parts: list[str] = []
    if is_prerelease:
        parts.append(
            f"> [!NOTE]\n"
            f"> **预发布体验版本**（签名状态：`{signature_status}`）：仅供实机体验与验收，不占用 `/releases/latest` 正式自动更新通道。"
        )

    parts.append(body_markdown)

    parts.append(
        "\n".join(
            [
                "## 📦 下载与安装说明",
                "",
                f"- **NSIS 安装版（`ChatFolio_{ver}_x64-setup.exe`）**：安装至当前用户目录，默认工作区位于 `%LOCALAPPDATA%\\ChatFolio\\workspace`（可自定义）；支持 `minisign` 签名自动更新。",
                f"- **免安装便携版（`ChatFolio-{ver}-windows-x64-portable.zip`）**：解压即用，内置 `.chatfolio-portable` 标记，配置与数据完全隔离在程序同目录 `data/` 与 `workspace/`；支持只读检查更新，不自动覆写。",
                "- **完整性校验与 SmartScreen 提示**：下载后建议对照 `SHA256SUMS.txt` 核验哈希；个人开源项目暂未购买商业代码签名证书，首次运行若弹出 Windows SmartScreen 提示，核对哈希无误后点击「更多信息 → 仍要运行」即可。",
            ]
        )
    )

    parts.append(
        "\n".join(
            [
                "## 📄 开源许可与对应源码",
                "",
                "- ChatFolio 自有代码采用 **MPL-2.0** 许可证；随包分发的裁剪版 FFmpeg 遵循 **LGPL-2.1-or-later**，内置 SILK v3 解码器遵循 **BSD-3-Clause**（详见包内 `THIRD_PARTY_NOTICES.md` 与 `THIRD_PARTY_FFMPEG_LGPL.txt`）。",
                "- 本版本安装版与便携版对应构建提交的完整源码，可直接在本页 **Assets** 下方下载 **`Source code (zip)`** 或 **`Source code (tar.gz)`**。",
            ]
        )
    )

    parts.append(
        "\n".join(
            [
                "## ⚠️ 使用边界",
                "",
                "- 仅适配 **Windows 10 / 11 x64** 与本地 **微信 PC 4.x** 存储结构（不支持 3.x 客户端，也不支持手机端直接提取）。",
                "- 核心层严格零联网且全程只读微信源目录；请仅处理你本人拥有合法访问权限的聊天记录与媒体文件。",
            ]
        )
    )

    if resolved_prev:
        parts.append(
            f"**Full Changelog**: https://github.com/{clean_repo}/compare/{resolved_prev}...{clean_tag}"
        )

    full_markdown = "\n\n".join(parts).strip() + "\n"
    updater_notes = _to_plain_updater_notes(
        tag=clean_tag,
        body_markdown=body_markdown,
        is_prerelease=is_prerelease,
    )

    _scan_text_clean(full_markdown, "generated release notes")
    _scan_text_clean(updater_notes, "generated updater notes")
    return full_markdown, updater_notes


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="生成 ChatFolio GitHub Release 与 updater 说明")
    parser.add_argument("--tag", required=True, help="目标发布 tag（例如 v0.1.0 或 v0.1.0-rc.1）")
    parser.add_argument("--repo", required=True, help="GitHub 仓库名（例如 shixiaogaoya/ChatFolio）")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="仓库根目录（默认自动定位）",
    )
    parser.add_argument(
        "--signature-status",
        default="signed",
        help="构建产物签名状态标记（signed / unsigned）",
    )
    parser.add_argument(
        "--prerelease",
        action="store_true",
        help="标记为预发布体验版",
    )
    parser.add_argument(
        "--notes-dir",
        type=Path,
        default=None,
        help="手写版本说明目录（默认 <repo-root>/docs/release-notes）",
    )
    parser.add_argument(
        "--prev-tag",
        default="",
        help="可选：显式指定上一个对比 tag",
    )
    parser.add_argument(
        "--commits-file",
        type=Path,
        default=None,
        help="可选：测试用提交列表文件（每行 `<sha>\\t<subject>`）",
    )
    parser.add_argument("--out", type=Path, required=True, help="完整 Release Markdown 输出路径")
    parser.add_argument(
        "--updater-notes-out",
        type=Path,
        default=None,
        help="可选：写入 latest.json notes 字段的精简纯文本摘要输出路径",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        full_markdown, updater_notes = build_release_notes(
            tag=args.tag,
            repo=args.repo,
            repo_root=args.repo_root.resolve(),
            signature_status=args.signature_status,
            is_prerelease=args.prerelease,
            notes_dir=args.notes_dir,
            prev_tag=args.prev_tag or None,
            commits_file=args.commits_file,
        )
        _write_text_atomic(args.out, full_markdown)
        if args.updater_notes_out is not None:
            _write_text_atomic(args.updater_notes_out, updater_notes + "\n")
        print(f"Release notes generated: {args.out}")
        return 0
    except ReleaseNotesError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
