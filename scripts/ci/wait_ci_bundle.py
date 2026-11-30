#!/usr/bin/env python3
"""等待指定提交 SHA 的 ci.yml 完成 rust-windows 与 bundle-windows 并确认 artifact 可用。

仅依赖 Python 3 标准库 + GitHub CLI (`gh api`)。
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import time
from typing import Any, Callable, Sequence
import urllib.parse


COMMIT_SHA_RE = re.compile(r"^[0-9a-fA-F]{40}$")
ALLOWED_EVENTS = frozenset({"push", "workflow_dispatch"})
REQUIRED_JOBS = ("rust-windows", "bundle-windows")
PERMISSION_HINTS = (
    "401",
    "403",
    "forbidden",
    "resource not accessible",
    "requires authentication",
    "bad credentials",
)


class CiWaitError(RuntimeError):
    """等待 CI 构建产物过程中的受控失败。"""


class CiWaitPermissionError(CiWaitError):
    """GitHub Actions API 权限不足或认证失败（需立即中断，不可静默重试）。"""


@dataclass(frozen=True)
class CiBundleMatch:
    run_id: int
    run_url: str
    event: str
    artifact_name: str
    artifact_id: int


ApiGetFn = Callable[[str], Any]


def default_gh_api_get(endpoint: str) -> Any:
    proc = subprocess.run(
        ["gh", "api", endpoint],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or f"exit code {proc.returncode}").strip()
        lowered = detail.lower()
        if any(hint in lowered for hint in PERMISSION_HINTS):
            raise CiWaitPermissionError(
                f"GitHub Actions API 权限不足或认证失败（{endpoint}）：{detail}"
            )
        raise CiWaitError(f"调用 `gh api {endpoint}` 失败：{detail}")
    try:
        return json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise CiWaitError(f"解析 `gh api {endpoint}` JSON 输出失败：{exc}") from exc


def _sort_candidate_runs(runs: Sequence[dict[str, Any]], *, prefer_event: str) -> list[dict[str, Any]]:
    def _sort_key(run: dict[str, Any]) -> tuple[int, int, str, int]:
        is_preferred = 1 if run.get("event") == prefer_event else 0
        run_num = int(run.get("run_number") or 0)
        created_at = str(run.get("created_at") or "")
        run_id = int(run.get("id") or 0)
        return (is_preferred, run_num, created_at, run_id)

    return sorted(runs, key=_sort_key, reverse=True)


def _evaluate_run_jobs(
    jobs: Sequence[dict[str, Any]],
) -> tuple[str, str]:
    """返回 `(state, summary)`，state 为 `ready` / `pending` / `failed`。"""
    by_name: dict[str, dict[str, Any]] = {}
    for job in jobs:
        name = job.get("name")
        if isinstance(name, str) and name not in by_name:
            by_name[name] = job

    policy_job = by_name.get("openspec-and-policy")
    if policy_job is not None:
        if policy_job.get("status") == "completed" and policy_job.get("conclusion") not in ("success", "skipped"):
            return "failed", f"openspec-and-policy={policy_job.get('conclusion')}"

    parts: list[str] = []
    any_pending = False
    for job_name in REQUIRED_JOBS:
        job = by_name.get(job_name)
        if job is None:
            any_pending = True
            parts.append(f"{job_name}=missing")
            continue
        status = str(job.get("status") or "unknown")
        conclusion = str(job.get("conclusion") or "")
        if status != "completed":
            any_pending = True
            parts.append(f"{job_name}={status}")
        elif conclusion != "success":
            return "failed", f"{job_name}=completed/{conclusion}"
        else:
            parts.append(f"{job_name}=success")

    if any_pending:
        return "pending", ", ".join(parts)
    return "ready", ", ".join(parts)


def wait_for_ci_bundle(
    *,
    repo: str,
    sha: str,
    workflow: str = "ci.yml",
    artifact_name: str,
    timeout_seconds: int = 1800,
    poll_interval: int = 20,
    not_found_grace_seconds: int = 90,
    prefer_event: str = "push",
    api_get: ApiGetFn = default_gh_api_get,
    sleep_fn: Callable[[float], None] = time.sleep,
    monotonic_fn: Callable[[], float] = time.monotonic,
    log_fn: Callable[[str], None] = lambda msg: print(msg, flush=True),
) -> CiBundleMatch:
    clean_repo = repo.strip()
    if "/" not in clean_repo:
        raise CiWaitError(f"`--repo` 格式非法，应为 owner/name：{repo!r}")
    clean_sha = sha.strip().lower()
    if not COMMIT_SHA_RE.match(clean_sha):
        raise CiWaitError(f"`--sha` 必须为 40 位十六进制提交哈希：{sha!r}")
    if not artifact_name.strip():
        raise CiWaitError("`--artifact-name` 不能为空")

    workflow_quoted = urllib.parse.quote(workflow.strip(), safe="")
    runs_endpoint = f"repos/{clean_repo}/actions/workflows/{workflow_quoted}/runs?head_sha={clean_sha}&per_page=20"
    start = monotonic_fn()
    deadline = start + max(0, timeout_seconds)

    while True:
        runs_payload = api_get(runs_endpoint)
        raw_runs = runs_payload.get("workflow_runs") if isinstance(runs_payload, dict) else None
        if not isinstance(raw_runs, list):
            raise CiWaitError(f"GitHub Actions runs 响应格式异常：{runs_payload!r}")

        candidates = _sort_candidate_runs(
            [
                run
                for run in raw_runs
                if isinstance(run, dict)
                and str(run.get("head_sha") or "").lower() == clean_sha
                and str(run.get("event") or "") in ALLOWED_EVENTS
            ],
            prefer_event=prefer_event,
        )

        elapsed = monotonic_fn() - start
        if not candidates:
            if elapsed < not_found_grace_seconds and monotonic_fn() < deadline:
                log_fn(
                    f"[wait_ci_bundle] 暂未发现 {clean_sha[:8]} 的 {workflow} 构建记录，"
                    f"将在 {poll_interval}s 后重试（已等待 {int(elapsed)}s）..."
                )
                sleep_fn(poll_interval)
                continue
            raise CiWaitError(
                f"未找到提交 {clean_sha} 对应的 `{workflow}`（push/workflow_dispatch）构建记录；"
                "请先推送到 `main` 分支等待 CI 完成构建后再触发发布。"
            )

        any_in_progress = False
        failure_notes: list[str] = []

        for run in candidates:
            run_id = int(run["id"])
            run_url = str(run.get("html_url") or f"https://github.com/{clean_repo}/actions/runs/{run_id}")
            run_status = str(run.get("status") or "unknown")
            run_conclusion = str(run.get("conclusion") or "")
            event = str(run.get("event") or "")

            jobs_payload = api_get(f"repos/{clean_repo}/actions/runs/{run_id}/jobs?per_page=100")
            jobs = jobs_payload.get("jobs") if isinstance(jobs_payload, dict) else None
            if not isinstance(jobs, list):
                raise CiWaitError(f"获取 run {run_id} 的 jobs 列表失败：{jobs_payload!r}")

            job_state, summary = _evaluate_run_jobs(jobs)
            if job_state == "ready":
                if run_status != "completed":
                    any_in_progress = True
                    failure_notes.append(f"run #{run_id} ({event}): run status={run_status} ({summary})")
                    continue
                if run_conclusion != "success":
                    failure_notes.append(
                        f"run #{run_id} ({event}): run conclusion={run_conclusion} ({summary})"
                    )
                    continue

                artifacts_payload = api_get(
                    f"repos/{clean_repo}/actions/runs/{run_id}/artifacts?per_page=100"
                )
                artifacts = artifacts_payload.get("artifacts") if isinstance(artifacts_payload, dict) else None
                if not isinstance(artifacts, list):
                    raise CiWaitError(f"获取 run {run_id} 的 artifacts 列表失败：{artifacts_payload!r}")

                matched = next(
                    (
                        item
                        for item in artifacts
                        if isinstance(item, dict) and item.get("name") == artifact_name
                    ),
                    None,
                )
                if matched is None:
                    failure_notes.append(
                        f"run #{run_id} ({event}): 已成功但缺少 artifact `{artifact_name}`"
                    )
                    continue
                if matched.get("expired") is True:
                    failure_notes.append(
                        f"run #{run_id} ({event}): artifact `{artifact_name}` 已过期，请重新触发 `{workflow}`"
                    )
                    continue

                log_fn(
                    f"[wait_ci_bundle] 命中已通过构建 run #{run_id} ({event})：{summary}；"
                    f"artifact `{artifact_name}` (id={matched.get('id')})"
                )
                return CiBundleMatch(
                    run_id=run_id,
                    run_url=run_url,
                    event=event,
                    artifact_name=artifact_name,
                    artifact_id=int(matched["id"]),
                )

            if job_state == "pending" or run_status != "completed":
                any_in_progress = True
                failure_notes.append(f"run #{run_id} ({event}): {summary}")
            else:
                failure_notes.append(f"run #{run_id} ({event}): {summary}")

        if not any_in_progress:
            detail = "；".join(failure_notes) or "无可用成功构建"
            raise CiWaitError(
                f"提交 {clean_sha} 的 `{workflow}` 构建未满足发布前提"
                f"（需 `rust-windows` 与 `bundle-windows` 均成功且存在未过期产物 `{artifact_name}`）：{detail}"
            )

        if monotonic_fn() >= deadline:
            detail = "；".join(failure_notes)
            raise CiWaitError(
                f"等待 `{workflow}` 在 {clean_sha[:8]} 完成超时（超过 {timeout_seconds}s）：{detail}"
            )

        log_fn(f"[wait_ci_bundle] 等待 {workflow} 完成（已等待 {int(elapsed)}s）：{'；'.join(failure_notes)}")
        sleep_fn(poll_interval)


def _write_github_output(path: Path, match: CiBundleMatch) -> None:
    lines = [
        f"ci_run_id={match.run_id}",
        f"ci_run_url={match.run_url}",
        f"ci_run_event={match.event}",
        f"artifact_id={match.artifact_id}",
    ]
    with path.open("a", encoding="utf-8", newline="\n") as fh:
        for line in lines:
            fh.write(line + "\n")


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="等待 ci.yml 完成并定位可下载的 Windows 构建产物")
    parser.add_argument("--repo", required=True, help="GitHub 仓库（owner/repo）")
    parser.add_argument("--sha", required=True, help="40 位目标 commit SHA")
    parser.add_argument("--workflow", default="ci.yml", help="上游 CI 工作流文件名或 ID（默认 ci.yml）")
    parser.add_argument("--artifact-name", required=True, help="目标 artifact 名称")
    parser.add_argument("--timeout-seconds", type=int, default=1800, help="最大等待秒数（默认 1800 / 30 分钟）")
    parser.add_argument("--poll-interval", type=int, default=20, help="轮询间隔秒数（默认 20）")
    parser.add_argument(
        "--not-found-grace-seconds",
        type=int,
        default=90,
        help="尚未检索到 CI run 时的宽限秒数（默认 90）",
    )
    parser.add_argument("--prefer-event", default="push", help="优先选择的触发事件（默认 push）")
    parser.add_argument("--github-output", type=Path, default=None, help="可选：写入 GITHUB_OUTPUT 的文件路径")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        match = wait_for_ci_bundle(
            repo=args.repo,
            sha=args.sha,
            workflow=args.workflow,
            artifact_name=args.artifact_name,
            timeout_seconds=args.timeout_seconds,
            poll_interval=args.poll_interval,
            not_found_grace_seconds=args.not_found_grace_seconds,
            prefer_event=args.prefer_event,
        )
        if args.github_output is not None:
            _write_github_output(args.github_output, match)
        return 0
    except CiWaitError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
