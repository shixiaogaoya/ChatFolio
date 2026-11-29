#!/usr/bin/env python3
"""MemoTrace 仓库五条红线与工程门禁自动化审计脚本。

仅依赖 Python 3 标准库，兼容 Windows 与 Linux：
1. Workspace Lints 守卫：校验根 Cargo.toml 与 crates/*/Cargo.toml 的 lints 继承。
2. crates/core-* 零网络依赖与源码审计：检查 cargo metadata 正常依赖树及核心层生产源码。
3. 最小只读权限与 unsafe 边界审计：禁止越权进程访问/注入 API，限制 allow(unsafe_code) 白名单。
4. Git 跟踪文件隐私与大二进制门禁：校验禁用扩展名、体积上限与敏感文本（私钥/真实 wxid/个人路径）。
"""

from __future__ import annotations

import argparse
from collections import deque
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from typing import Any, Iterable, Sequence


LOCKFILE_NAMES = frozenset({
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
})

DEFAULT_MAX_FILE_BYTES = 512 * 1024  # 512 KiB
LOCKFILE_MAX_BYTES = 2 * 1024 * 1024  # 2 MiB

FORBIDDEN_NETWORK_CRATES = frozenset({
    "actix-web",
    "attohttpc",
    "awc",
    "axum",
    "curl",
    "curl-sys",
    "h2",
    "h3",
    "hickory-client",
    "hickory-proto",
    "hickory-resolver",
    "http",
    "http-body",
    "hyper",
    "hyper-rustls",
    "hyper-tls",
    "hyper-util",
    "isahc",
    "mio",
    "native-tls",
    "openssl",
    "openssl-sys",
    "quinn",
    "reqwest",
    "reqwest-middleware",
    "reqwest-retry",
    "rustls",
    "rustls-webpki",
    "socket2",
    "surf",
    "tide",
    "tokio-native-tls",
    "tokio-rustls",
    "tokio-tungstenite",
    "tonic",
    "trust-dns",
    "trust-dns-proto",
    "trust-dns-resolver",
    "tungstenite",
    "ureq",
    "ureq-proto",
    "warp",
    "winhttp",
})

CORE_NETWORK_CODE_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("std::net", re.compile(r"\bstd\s*::\s*net\b")),
    ("TcpStream", re.compile(r"\bTcpStream\b")),
    ("TcpListener", re.compile(r"\bTcpListener\b")),
    ("UdpSocket", re.compile(r"\bUdpSocket\b")),
    ("ToSocketAddrs", re.compile(r"\bToSocketAddrs\b")),
    ("WinHttp", re.compile(r"\bWinHttp")),
    ("InternetOpen", re.compile(r"\bInternetOpen")),
    ("URLDownloadToFile", re.compile(r"\bURLDownloadToFile")),
    ("Win32_Networking", re.compile(r"\bWin32_Networking")),
)

WIN32_PRIVILEGE_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("PROCESS_ALL_ACCESS", re.compile(r"\bPROCESS_ALL_ACCESS\b")),
    ("PROCESS_VM_WRITE", re.compile(r"\bPROCESS_VM_WRITE\b")),
    ("WriteProcessMemory", re.compile(r"\bWriteProcessMemory\b")),
    ("VirtualAllocEx", re.compile(r"\bVirtualAllocEx\b")),
    ("CreateRemoteThread", re.compile(r"\bCreateRemoteThread\b")),
    ("NtCreateThreadEx", re.compile(r"\bNtCreateThreadEx\b")),
    ("DebugActiveProcess", re.compile(r"\bDebugActiveProcess\b")),
    ("SetWindowsHookEx", re.compile(r"\bSetWindowsHookEx")),
    ("QueueUserAPC", re.compile(r"\bQueueUserAPC\b")),
    ("PROCESS_VM_OPERATION", re.compile(r"\bPROCESS_VM_OPERATION\b")),
    ("PROCESS_CREATE_THREAD", re.compile(r"\bPROCESS_CREATE_THREAD\b")),
    (
        "越权进程访问掩码字面量",
        re.compile(
            r"\b0x0*1[fF]_?(?:0[fF]{3}|[fF]{5})(?:_?(?:u8|u16|u32|u64|usize|i32|i64))?\b"
        ),
    ),
)

ALLOW_UNSAFE_CODE_RE = re.compile(r"#!?\[\s*allow\s*\([^]]*\bunsafe_code\b[^]]*\)\s*\]")

ALLOW_UNSAFE_WHITELIST = frozenset({
    "crates/core-key/src/win32_ffi.rs",
    "crates/core-media/src/silk_ffi.rs",
})

SILK_VENDOR_PREFIX = "crates/core-media/vendor/silk/"
CI_SCRIPTS_PREFIX = "scripts/ci/"

FORBIDDEN_EXTENSIONS = (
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
    ".exe",
    ".dll",
    ".so",
    ".dylib",
    ".msi",
    ".nsis",
    ".zip",
    ".7z",
)

SOURCE_AND_DOC_EXTS = frozenset({
    ".adoc",
    ".bat",
    ".c",
    ".cjs",
    ".cmd",
    ".cpp",
    ".css",
    ".h",
    ".hpp",
    ".html",
    ".js",
    ".json",
    ".jsx",
    ".lock",
    ".md",
    ".mjs",
    ".ps1",
    ".py",
    ".rs",
    ".rst",
    ".sh",
    ".svg",
    ".toml",
    ".ts",
    ".tsx",
    ".txt",
    ".xml",
    ".yaml",
    ".yml",
})

PRIVATE_KEY_RE = re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")
REAL_WXID_RE = re.compile(r"\bwxid_[a-z0-9]{10,}(?:_[0-9a-f]{4})?\b", re.IGNORECASE)
SYNTHETIC_WXID_PREFIX_RE = re.compile(
    r"^wxid_(?:synthetic|test|demo|sample|alice|bob|charlie|self|alpha|beta|"
    r"offline|empty|cli|media|voice|acct|v42|xxx|abc123|fake|mock|example|placeholder)",
    re.IGNORECASE,
)
PERSONAL_XWECHAT_PATH_RE = re.compile(
    r"[A-Za-z]:(?:\\\\|\\|/)[^\r\n\"'`]*xwechat_files"
    r"(?:\\\\|\\|/)(?:[^\r\n\"'`]*(?:\\\\|\\|/))?wxid_[A-Za-z0-9_-]+",
    re.IGNORECASE,
)

RUST_ITEM_KEYWORDS = frozenset({
    "async",
    "const",
    "enum",
    "extern",
    "fn",
    "impl",
    "macro_rules",
    "mod",
    "pub",
    "static",
    "struct",
    "trait",
    "type",
    "union",
    "unsafe",
    "use",
})

CFG_TEST_INNER_RE = re.compile(
    r"^\s*cfg\s*\(\s*(?:test|all\s*\([^)]*\btest\b[^)]*\))\s*\)\s*$",
    re.DOTALL,
)


@dataclass(frozen=True)
class AuditViolation:
    """单条红线违规记录。"""

    rule: str
    path: str
    reason: str
    line: int | None = None

    def format(self) -> str:
        """格式化为 `path[:line]: [rule] reason`。"""
        location = f"{self.path}:{self.line}" if self.line is not None else self.path
        return f"{location}: [{self.rule}] {self.reason}"


def _to_posix_rel(path: Path, repo_root: Path) -> str:
    return path.relative_to(repo_root).as_posix()


def _is_ident_char(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def _scan_raw_string_end(source: str, start: int) -> int | None:
    """若 `start` 处为 Rust 原始字符串（r/br/cr + #* + \"），返回结束引号及 # 后的索引。"""
    n = len(source)
    if start > 0 and _is_ident_char(source[start - 1]):
        return None
    idx = start
    if source.startswith(("br", "cr"), idx):
        idx += 2
    elif source.startswith("r", idx):
        idx += 1
    else:
        return None

    hashes = 0
    while idx < n and source[idx] == "#":
        hashes += 1
        idx += 1
    if idx >= n or source[idx] != '"':
        return None
    idx += 1
    closing = '"' + ("#" * hashes)
    end = source.find(closing, idx)
    if end == -1:
        return n
    return end + len(closing)


def _scan_normal_string_end(source: str, start: int) -> int | None:
    """若 `start` 处为普通/字节/C 字符串（\" / b\" / c\"），返回闭合引号后的索引。"""
    n = len(source)
    idx = start
    if source.startswith(('b"', 'c"'), idx):
        if start > 0 and _is_ident_char(source[start - 1]):
            return None
        idx += 2
    elif source[idx] == '"':
        idx += 1
    else:
        return None

    while idx < n:
        ch = source[idx]
        if ch == "\\":
            idx += 2
            continue
        if ch == '"':
            return idx + 1
        idx += 1
    return n


def _scan_char_literal_end(source: str, start: int) -> int | None:
    """若 `start` 处为字符或字节字面量（非生命周期），返回闭合单引号后的索引。"""
    n = len(source)
    idx = start
    if source.startswith("b'", idx):
        if start > 0 and _is_ident_char(source[start - 1]):
            return None
        idx += 2
    elif source[idx] == "'":
        idx += 1
    else:
        return None

    if idx >= n:
        return None
    if source[idx] == "\\":
        idx += 2
        while idx < n and source[idx] not in ("'", "\n"):
            idx += 1
        if idx < n and source[idx] == "'":
            return idx + 1
        return None
    if idx + 1 < n and source[idx] != "'" and source[idx] != "\n" and source[idx + 1] == "'":
        return idx + 2
    return None


def _blank_span(chars: list[str], start: int, end: int) -> None:
    for pos in range(start, end):
        if chars[pos] != "\n":
            chars[pos] = " "


def strip_rust_comments(source: str) -> str:
    """剔除 Rust 单行 `//` 与可嵌套块注释 `/* */`，保留换行符以维持行号一致。"""
    n = len(source)
    chars = list(source)
    i = 0
    while i < n:
        raw_end = _scan_raw_string_end(source, i)
        if raw_end is not None:
            i = raw_end
            continue

        str_end = _scan_normal_string_end(source, i)
        if str_end is not None:
            i = str_end
            continue

        char_end = _scan_char_literal_end(source, i)
        if char_end is not None:
            i = char_end
            continue

        if source.startswith("//", i):
            end = source.find("\n", i + 2)
            if end == -1:
                end = n
            _blank_span(chars, i, end)
            i = end
            continue

        if source.startswith("/*", i):
            start = i
            i += 2
            depth = 1
            while i < n and depth > 0:
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            _blank_span(chars, start, i)
            continue

        i += 1

    return "".join(chars)


def _skip_literal_if_any(source: str, idx: int) -> int | None:
    for scanner in (_scan_raw_string_end, _scan_normal_string_end, _scan_char_literal_end):
        end = scanner(source, idx)
        if end is not None:
            return end
    return None


def _read_attr_bounds(source: str, hash_idx: int) -> tuple[bool, int, str] | None:
    """解析 `#` 起始的 Rust 属性，返回 `(is_inner, end_idx, inner_text)`。"""
    n = len(source)
    i = hash_idx + 1
    while i < n and source[i].isspace():
        i += 1
    is_inner = False
    if i < n and source[i] == "!":
        is_inner = True
        i += 1
        while i < n and source[i].isspace():
            i += 1
    if i >= n or source[i] != "[":
        return None
    content_start = i + 1
    depth = 1
    i += 1
    while i < n and depth > 0:
        lit_end = _skip_literal_if_any(source, i)
        if lit_end is not None:
            i = lit_end
            continue
        if source[i] == "[":
            depth += 1
        elif source[i] == "]":
            depth -= 1
            if depth == 0:
                return is_inner, i + 1, source[content_start:i]
        i += 1
    return is_inner, n, source[content_start:n]


def _consume_cfg_test_item(source: str, chars: list[str], item_start: int) -> int:
    """将紧随 `#[cfg(test)]` 之后的一个 Rust 项或结构体字段替换为空格（保留换行）。"""
    n = len(source)
    i = item_start

    # 跳过同项上堆叠的其他外部属性 `#[...]`
    while True:
        while i < n and source[i].isspace():
            i += 1
        if i < n and source[i] == "#":
            attr = _read_attr_bounds(source, i)
            if attr is not None and not attr[0]:
                _blank_span(chars, i, attr[1])
                i = attr[1]
                continue
        break

    # 判断起始词是否属于声明项（如 const/static/type/use 或 mod/fn/struct 等）
    j = i
    while j < n and (_is_ident_char(source[j])):
        j += 1
    first_word = source[i:j]
    is_item = first_word in RUST_ITEM_KEYWORDS
    needs_semicolon = first_word in {"const", "static", "type", "use"}
    if first_word == "pub":
        k = j
        while k < n and source[k].isspace():
            k += 1
        if k < n and source[k] == "(":
            pdepth = 1
            k += 1
            while k < n and pdepth > 0:
                if source[k] == "(":
                    pdepth += 1
                elif source[k] == ")":
                    pdepth -= 1
                k += 1
            while k < n and source[k].isspace():
                k += 1
        m = k
        while m < n and _is_ident_char(source[m]):
            m += 1
        second_word = source[k:m]
        if second_word in {"const", "static", "type", "use"}:
            needs_semicolon = True

    paren_depth = 0
    bracket_depth = 0
    brace_depth = 0
    saw_brace = False

    while i < n:
        lit_end = _skip_literal_if_any(source, i)
        if lit_end is not None:
            _blank_span(chars, i, lit_end)
            i = lit_end
            continue

        ch = source[i]
        if ch == "(":
            paren_depth += 1
        elif ch == ")":
            if paren_depth == 0:
                return i
            paren_depth -= 1
        elif ch == "[":
            bracket_depth += 1
        elif ch == "]":
            if bracket_depth == 0:
                return i
            bracket_depth -= 1
        elif ch == "{":
            brace_depth += 1
            saw_brace = True
        elif ch == "}":
            if brace_depth == 0:
                # 若未开过 `{` 却遇到外层闭合 `}`（如结构体最后一个带 #[cfg(test)] 且无尾逗号的字段），不吞掉外层 `}`
                return i
            brace_depth -= 1
            if chars[i] != "\n":
                chars[i] = " "
            i += 1
            if paren_depth == 0 and bracket_depth == 0 and brace_depth == 0 and not needs_semicolon:
                return i
            continue
        elif paren_depth == 0 and bracket_depth == 0 and brace_depth == 0:
            if ch == ";":
                if chars[i] != "\n":
                    chars[i] = " "
                return i + 1
            if ch == "," and not is_item and not saw_brace:
                if chars[i] != "\n":
                    chars[i] = " "
                return i + 1

        if chars[i] != "\n":
            chars[i] = " "
        i += 1

    return i


def strip_rust_comments_and_cfg_test(source: str) -> str:
    """先剔除 Rust 注释，再剔除 `#[cfg(test)]` / `#![cfg(test)]` 作用域，保留全部换行符。"""
    comment_stripped = strip_rust_comments(source)
    chars = list(comment_stripped)
    n = len(comment_stripped)
    i = 0
    while i < n:
        lit_end = _skip_literal_if_any(comment_stripped, i)
        if lit_end is not None:
            i = lit_end
            continue

        if comment_stripped[i] == "#":
            attr = _read_attr_bounds(comment_stripped, i)
            if attr is not None:
                is_inner, attr_end, inner_text = attr
                if CFG_TEST_INNER_RE.match(inner_text):
                    _blank_span(chars, i, attr_end)
                    if is_inner:
                        _blank_span(chars, attr_end, n)
                        break
                    i = _consume_cfg_test_item(comment_stripped, chars, attr_end)
                    continue
        i += 1

    return "".join(chars)


def _find_line_number(text: str, needle: str) -> int | None:
    for lineno, line in enumerate(text.splitlines(), 1):
        if needle in line:
            return lineno
    return None


def _is_deny_lint(value: Any) -> bool:
    if value == "deny":
        return True
    if isinstance(value, dict):
        return value.get("level") == "deny"
    return False


def audit_workspace_lints(repo_root: Path) -> list[AuditViolation]:
    """门禁 1：校验根 Cargo.toml 与所有 crates/*/Cargo.toml 的 workspace lints 配置。"""
    violations: list[AuditViolation] = []
    root_cargo = repo_root / "Cargo.toml"
    if not root_cargo.is_file():
        return [
            AuditViolation(
                rule="workspace-lints",
                path="Cargo.toml",
                reason="缺少仓库根 Cargo.toml",
            )
        ]

    root_text = root_cargo.read_text(encoding="utf-8")
    try:
        root_data = tomllib.loads(root_text)
    except tomllib.TOMLDecodeError as exc:
        return [
            AuditViolation(
                rule="workspace-lints",
                path="Cargo.toml",
                reason=f"根 Cargo.toml 解析失败: {exc}",
            )
        ]

    ws_lints = root_data.get("workspace", {}).get("lints", {})
    rust_lints = ws_lints.get("rust", {}) if isinstance(ws_lints, dict) else {}
    clippy_lints = ws_lints.get("clippy", {}) if isinstance(ws_lints, dict) else {}

    if not isinstance(rust_lints, dict) or not _is_deny_lint(rust_lints.get("unsafe_code")):
        violations.append(
            AuditViolation(
                rule="workspace-lints",
                path="Cargo.toml",
                line=_find_line_number(root_text, "unsafe_code"),
                reason='[workspace.lints.rust] 必须声明 `unsafe_code = "deny"`',
            )
        )

    for key in ("unwrap_used", "expect_used"):
        if not isinstance(clippy_lints, dict) or not _is_deny_lint(clippy_lints.get(key)):
            violations.append(
                AuditViolation(
                    rule="workspace-lints",
                    path="Cargo.toml",
                    line=_find_line_number(root_text, key),
                    reason=f'[workspace.lints.clippy] 必须声明 `{key} = "deny"`',
                )
            )

    crates_dir = repo_root / "crates"
    crate_manifests = sorted(crates_dir.glob("*/Cargo.toml")) if crates_dir.is_dir() else []
    if not crate_manifests:
        violations.append(
            AuditViolation(
                rule="workspace-lints",
                path="crates",
                reason="未找到任何 crates/*/Cargo.toml",
            )
        )
        return violations

    for manifest in crate_manifests:
        rel = _to_posix_rel(manifest, repo_root)
        text = manifest.read_text(encoding="utf-8")
        try:
            data = tomllib.loads(text)
        except tomllib.TOMLDecodeError as exc:
            violations.append(
                AuditViolation(
                    rule="workspace-lints",
                    path=rel,
                    reason=f"Cargo.toml 解析失败: {exc}",
                )
            )
            continue

        lints_section = data.get("lints")
        if not isinstance(lints_section, dict) or lints_section.get("workspace") is not True:
            violations.append(
                AuditViolation(
                    rule="workspace-lints",
                    path=rel,
                    line=_find_line_number(text, "[lints]"),
                    reason="每个 crate 必须声明 `[lints]` 与 `workspace = true`",
                )
            )

    return violations


def _is_normal_dep(dep_entry: dict[str, Any]) -> bool:
    dep_kinds = dep_entry.get("dep_kinds")
    if not dep_kinds:
        return True
    for entry in dep_kinds:
        if not isinstance(entry, dict):
            return True
        if "kind" not in entry or entry.get("kind") in (None, "normal"):
            return True
    return False


def audit_cargo_metadata_dict(metadata: dict[str, Any]) -> list[AuditViolation]:
    """基于解析后的 `cargo metadata` JSON 字典审计 `memotrace-core-*` 正常依赖树。"""
    violations: list[AuditViolation] = []
    packages = metadata.get("packages", [])
    resolve = metadata.get("resolve", {})
    nodes = resolve.get("nodes", []) if isinstance(resolve, dict) else []

    pkg_by_id: dict[str, dict[str, Any]] = {
        pkg["id"]: pkg for pkg in packages if isinstance(pkg, dict) and "id" in pkg
    }
    node_by_id: dict[str, dict[str, Any]] = {
        node["id"]: node for node in nodes if isinstance(node, dict) and "id" in node
    }

    core_roots = [
        pkg
        for pkg in packages
        if isinstance(pkg, dict)
        and isinstance(pkg.get("name"), str)
        and pkg["name"].startswith("memotrace-core-")
    ]

    for root_pkg in sorted(core_roots, key=lambda p: str(p.get("name", ""))):
        root_id = root_pkg["id"]
        root_name = root_pkg["name"]
        manifest_path = root_pkg.get("manifest_path") or f"crates/{root_name.removeprefix('memotrace-')}/Cargo.toml"
        visited: set[str] = {root_id}
        queue: deque[tuple[str, list[str]]] = deque([(root_id, [root_name])])
        reported_for_root: set[str] = set()

        while queue:
            current_id, chain = queue.popleft()
            node = node_by_id.get(current_id)
            if not node:
                continue

            deps = node.get("deps")
            if isinstance(deps, list):
                next_ids = [
                    dep["pkg"]
                    for dep in deps
                    if isinstance(dep, dict) and "pkg" in dep and _is_normal_dep(dep)
                ]
            else:
                next_ids = [
                    dep_id for dep_id in node.get("dependencies", []) if isinstance(dep_id, str)
                ]

            for dep_id in next_ids:
                dep_pkg = pkg_by_id.get(dep_id)
                dep_name = str(dep_pkg.get("name", dep_id)) if dep_pkg else dep_id
                normalized = dep_name.lower().replace("_", "-")
                new_chain = [*chain, dep_name]
                if normalized in FORBIDDEN_NETWORK_CRATES and dep_name not in reported_for_root:
                    reported_for_root.add(dep_name)
                    violations.append(
                        AuditViolation(
                            rule="core-no-network-deps",
                            path=str(manifest_path),
                            reason=(
                                f"{root_name} 的普通依赖树禁止引入网络/HTTP/TLS crate `{dep_name}` "
                                f"(依赖链: {' -> '.join(new_chain)})"
                            ),
                        )
                    )
                if dep_id not in visited:
                    visited.add(dep_id)
                    queue.append((dep_id, new_chain))

    return violations


def audit_core_network_deps(repo_root: Path) -> list[AuditViolation]:
    """调用 `cargo metadata` 并检查 `memotrace-core-*` 正常依赖树。"""
    cmd = [
        "cargo",
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        "x86_64-pc-windows-msvc",
    ]
    try:
        proc = subprocess.run(
            cmd,
            cwd=repo_root,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
    except OSError as exc:
        return [
            AuditViolation(
                rule="core-no-network-deps",
                path="Cargo.toml",
                reason=f"无法执行 cargo metadata: {exc}",
            )
        ]

    if proc.returncode != 0:
        err = (proc.stderr or proc.stdout).strip().splitlines()
        detail = err[-1] if err else f"exit code {proc.returncode}"
        return [
            AuditViolation(
                rule="core-no-network-deps",
                path="Cargo.toml",
                reason=f"cargo metadata 执行失败: {detail}",
            )
        ]

    try:
        metadata = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        return [
            AuditViolation(
                rule="core-no-network-deps",
                path="Cargo.toml",
                reason=f"cargo metadata JSON 解析失败: {exc}",
            )
        ]

    return audit_cargo_metadata_dict(metadata)


def _scan_patterns_by_line(
    masked_source: str,
    rel_path: str,
    rule: str,
    patterns: Sequence[tuple[str, re.Pattern[str]]],
) -> list[AuditViolation]:
    violations: list[AuditViolation] = []
    for lineno, line in enumerate(masked_source.splitlines(), 1):
        for label, pat in patterns:
            match = pat.search(line)
            if match:
                violations.append(
                    AuditViolation(
                        rule=rule,
                        path=rel_path,
                        line=lineno,
                        reason=f"生产代码禁止出现 `{label}`（命中 `{match.group(0)}`）",
                    )
                )
    return violations


def _iter_crate_rs_files(
    repo_root: Path,
    *,
    core_only: bool = False,
    include_tests: bool = False,
) -> list[Path]:
    crates_dir = repo_root / "crates"
    if not crates_dir.is_dir():
        return []
    files: list[Path] = []
    pattern = "core-*" if core_only else "*"
    for crate_dir in sorted(crates_dir.glob(pattern)):
        if not crate_dir.is_dir():
            continue
        if include_tests:
            candidates = sorted(crate_dir.rglob("*.rs"))
        else:
            candidates = []
            src_dir = crate_dir / "src"
            if src_dir.is_dir():
                candidates.extend(sorted(src_dir.rglob("*.rs")))
            build_rs = crate_dir / "build.rs"
            if build_rs.is_file():
                candidates.append(build_rs)
        for path in candidates:
            rel = _to_posix_rel(path, repo_root)
            if rel.startswith(SILK_VENDOR_PREFIX):
                continue
            files.append(path)
    return files


def audit_core_network_source(repo_root: Path) -> list[AuditViolation]:
    """门禁 2（源码）：检查 `crates/core-*` 生产代码中是否出现网络/HTTP API。"""
    violations: list[AuditViolation] = []
    for path in _iter_crate_rs_files(repo_root, core_only=True, include_tests=False):
        rel = _to_posix_rel(path, repo_root)
        raw = path.read_text(encoding="utf-8")
        masked = strip_rust_comments_and_cfg_test(raw)
        violations.extend(
            _scan_patterns_by_line(
                masked,
                rel,
                "core-no-network-source",
                CORE_NETWORK_CODE_PATTERNS,
            )
        )
    return violations


def audit_win32_permissions_and_unsafe(repo_root: Path) -> list[AuditViolation]:
    """门禁 3：检查 Win32 越权访问/注入 API 与 `allow(unsafe_code)` 白名单边界。"""
    violations: list[AuditViolation] = []

    for path in _iter_crate_rs_files(repo_root, core_only=False, include_tests=False):
        rel = _to_posix_rel(path, repo_root)
        raw = path.read_text(encoding="utf-8")
        masked = strip_rust_comments_and_cfg_test(raw)
        violations.extend(
            _scan_patterns_by_line(
                masked,
                rel,
                "min-readonly-privilege",
                WIN32_PRIVILEGE_PATTERNS,
            )
        )

    for path in _iter_crate_rs_files(repo_root, core_only=False, include_tests=True):
        rel = _to_posix_rel(path, repo_root)
        if rel in ALLOW_UNSAFE_WHITELIST:
            continue
        raw = path.read_text(encoding="utf-8")
        comment_stripped = strip_rust_comments(raw)
        for lineno, line in enumerate(comment_stripped.splitlines(), 1):
            match = ALLOW_UNSAFE_CODE_RE.search(line)
            if match:
                violations.append(
                    AuditViolation(
                        rule="unsafe-whitelist",
                        path=rel,
                        line=lineno,
                        reason=(
                            f"非白名单文件禁止声明 `{match.group(0)}`；"
                            f"仅允许 {', '.join(sorted(ALLOW_UNSAFE_WHITELIST))}"
                        ),
                    )
                )

    return violations


def list_tracked_files(repo_root: Path) -> list[str]:
    """优先使用 `git ls-files -z` 枚举已跟踪文件；非 Git 临时目录回退到目录遍历。"""
    git_marker = repo_root / ".git"
    if git_marker.exists():
        proc = subprocess.run(
            ["git", "-C", str(repo_root), "ls-files", "-z"],
            capture_output=True,
            check=False,
        )
        if proc.returncode == 0:
            raw_items = proc.stdout.decode("utf-8", errors="strict").split("\0")
            return sorted(item for item in raw_items if item)

    discovered: list[str] = []
    for path in repo_root.rglob("*"):
        if not path.is_file():
            continue
        rel = _to_posix_rel(path, repo_root)
        parts = rel.split("/")
        if ".git" in parts or "target" in parts:
            continue
        discovered.append(rel)
    return sorted(discovered)


def _is_forbidden_filename(rel_path: str) -> str | None:
    name = Path(rel_path).name
    name_lower = name.lower()

    for ext in FORBIDDEN_EXTENSIONS:
        if name_lower.endswith(ext):
            return f"禁止提交敏感数据或二进制文件后缀 `{ext}`"

    if name_lower.startswith("key_") and name_lower.endswith(".statistic"):
        return "禁止提交微信 `key_*.statistic` 统计文件"

    if name_lower.startswith("ffmpeg"):
        suffix = Path(name_lower).suffix
        if suffix not in SOURCE_AND_DOC_EXTS:
            return "禁止提交非源码/非文档的 `ffmpeg*` 二进制或压缩包"

    return None


def audit_tracked_privacy_and_binaries(
    repo_root: Path,
    tracked_files: Iterable[str] | None = None,
) -> list[AuditViolation]:
    """门禁 4：检查已跟踪文件的禁用格式、体积上限与敏感文本泄露。"""
    violations: list[AuditViolation] = []
    rel_paths = list(tracked_files) if tracked_files is not None else list_tracked_files(repo_root)

    for rel in rel_paths:
        norm_rel = rel.replace("\\", "/")
        full_path = repo_root / norm_rel
        if not full_path.is_file():
            continue

        forbidden_reason = _is_forbidden_filename(norm_rel)
        if forbidden_reason is not None:
            violations.append(
                AuditViolation(
                    rule="forbidden-tracked-file",
                    path=norm_rel,
                    reason=forbidden_reason,
                )
            )
            continue

        size = full_path.stat().st_size
        file_name = Path(norm_rel).name
        max_bytes = LOCKFILE_MAX_BYTES if file_name in LOCKFILE_NAMES else DEFAULT_MAX_FILE_BYTES
        if size > max_bytes:
            violations.append(
                AuditViolation(
                    rule="max-file-size",
                    path=norm_rel,
                    reason=f"文件体积 {size} 字节超过上限 {max_bytes} 字节",
                )
            )
            continue

        if norm_rel.startswith(CI_SCRIPTS_PREFIX) or norm_rel.startswith(SILK_VENDOR_PREFIX):
            continue

        raw_bytes = full_path.read_bytes()
        if b"\x00" in raw_bytes:
            continue

        text = raw_bytes.decode("utf-8", errors="ignore")
        for lineno, line in enumerate(text.splitlines(), 1):
            if PRIVATE_KEY_RE.search(line):
                violations.append(
                    AuditViolation(
                        rule="private-key-leak",
                        path=norm_rel,
                        line=lineno,
                        reason="检测到私钥块头 `-----BEGIN ... PRIVATE KEY-----`",
                    )
                )

            for match in REAL_WXID_RE.finditer(line):
                token = match.group(0)
                if not SYNTHETIC_WXID_PREFIX_RE.match(token):
                    violations.append(
                        AuditViolation(
                            rule="real-wxid-leak",
                            path=norm_rel,
                            line=lineno,
                            reason=f"检测到疑似真实微信 ID `{token}`",
                        )
                    )

            path_match = PERSONAL_XWECHAT_PATH_RE.search(line)
            if path_match:
                violations.append(
                    AuditViolation(
                        rule="personal-xwechat-path",
                        path=norm_rel,
                        line=lineno,
                        reason="检测到含个人绝对路径与 wxid 的 xwechat_files 路径片段",
                    )
                )

    return violations


def run_all_audits(
    repo_root: Path,
    *,
    skip_cargo_metadata: bool = False,
    metadata_override: dict[str, Any] | None = None,
    tracked_files: Iterable[str] | None = None,
) -> list[AuditViolation]:
    """执行全部红线门禁审计并返回违规列表。"""
    violations: list[AuditViolation] = []
    violations.extend(audit_workspace_lints(repo_root))

    if metadata_override is not None:
        violations.extend(audit_cargo_metadata_dict(metadata_override))
    elif not skip_cargo_metadata:
        violations.extend(audit_core_network_deps(repo_root))

    violations.extend(audit_core_network_source(repo_root))
    violations.extend(audit_win32_permissions_and_unsafe(repo_root))
    violations.extend(audit_tracked_privacy_and_binaries(repo_root, tracked_files=tracked_files))
    return violations


def _default_repo_root() -> Path:
    cwd = Path.cwd()
    if (cwd / "Cargo.toml").is_file():
        return cwd
    return Path(__file__).resolve().parents[2]


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="MemoTrace 红线自动化审计脚本")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=None,
        help="仓库根目录路径（默认当前工作目录或脚本所在仓库根目录）",
    )
    parser.add_argument(
        "--skip-cargo-metadata",
        action="store_true",
        help="跳过 cargo metadata 依赖树检查（适用于无 Rust 工具链的 Linux CI Job）",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    repo_root = (args.repo_root or _default_repo_root()).resolve()
    violations = run_all_audits(repo_root, skip_cargo_metadata=args.skip_cargo_metadata)
    if violations:
        print(f"Redline audit FAILED with {len(violations)} violation(s):", file=sys.stderr)
        for item in violations:
            print(f"  - {item.format()}", file=sys.stderr)
        return 1

    mode = "without cargo metadata" if args.skip_cargo_metadata else "full"
    print(f"Redline audit PASSED ({mode}) at {repo_root}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
