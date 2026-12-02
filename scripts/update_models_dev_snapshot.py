#!/usr/bin/env python3
"""从 https://models.dev/api.json 生成精简的随包离线模型参数快照（src/data/modelsDevSnapshot.json）。

仅使用 Python 3 标准库；输出体积严格低于仓库 512 KiB 红线限制，并自检敏感文本。
"""

from __future__ import annotations

from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sys
import time
import urllib.request

MODELS_DEV_URL = "https://models.dev/api.json"
MAX_SNAPSHOT_BYTES = 256 * 1024
PRIVATE_KEY_RE = re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")
WXID_RE = re.compile(r"\bwxid_[a-z0-9]{10,}(?:_[0-9a-f]{4})?\b", re.IGNORECASE)

PRIMARY_PROVIDERS = frozenset({
    "openai",
    "anthropic",
    "google",
    "deepseek",
    "xai",
    "alibaba",
    "alibaba-cn",
    "alibaba-coding-plan",
    "alibaba-coding-plan-cn",
    "zhipuai",
    "zhipuai-coding-plan",
    "moonshotai",
    "moonshotai-cn",
    "kimi-code-plan-cn",
    "kimi-code-plan-global",
    "minimax",
    "minimax-cn",
    "minimax-coding-plan",
    "minimax-cn-coding-plan",
    "volcengine",
    "volcengine-coding-plan",
    "doubao",
    "mistral",
    "meta",
    "cohere",
    "perplexity",
    "xiaomi",
    "xiaomi-token-plan-cn",
    "stepfun",
    "stepfun-ai",
    "tencent",
    "tencent-tokenhub",
    "tencent-coding-plan",
    "baidu",
    "ollama-cloud",
})

AGGREGATOR_PROVIDERS = frozenset({
    "openrouter",
    "siliconflow",
    "siliconflow-cn",
    "togetherai",
    "fireworks-ai",
    "groq",
    "deepinfra",
})


def provider_tier(provider_id: str) -> int:
    if provider_id in PRIMARY_PROVIDERS:
        return 2
    if provider_id in AGGREGATOR_PROVIDERS:
        return 1
    return 0


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    out_path = repo_root / "src" / "data" / "modelsDevSnapshot.json"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    req = urllib.request.Request(
        MODELS_DEV_URL,
        headers={"User-Agent": "ChatFolio-Snapshot/1.0"},
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        raw_bytes = resp.read()
    data = json.loads(raw_bytes.decode("utf-8"))
    if not isinstance(data, dict):
        print("Error: models.dev root JSON is not an object", file=sys.stderr)
        return 1

    ranked: dict[str, tuple[int, list[object]]] = {}
    for pid, pval in data.items():
        if not isinstance(pval, dict):
            continue
        models = pval.get("models")
        if not isinstance(models, dict):
            continue
        tier = provider_tier(pid)
        for mkey, mval in models.items():
            if not isinstance(mval, dict):
                continue
            lim = mval.get("limit")
            if not isinstance(lim, dict):
                continue
            ctx = lim.get("context")
            if not isinstance(ctx, int) or isinstance(ctx, bool) or not (2048 <= ctx <= 10_000_000):
                continue
            raw_out = lim.get("output")
            max_out = (
                raw_out
                if isinstance(raw_out, int) and not isinstance(raw_out, bool) and raw_out > 0
                else None
            )
            raw_id = str(mval.get("id") or mkey).strip().lower()
            if not raw_id:
                continue
            short_id = raw_id.split("/", 1)[1].strip() if "/" in raw_id else raw_id
            if not short_id:
                continue
            name = str(mval.get("name") or raw_id).strip()[:96]
            reasoning = 1 if bool(mval.get("reasoning", False)) else 0
            supports_temp = 1 if bool(mval.get("temperature", True)) else 0
            tuple_val: list[object] = [name, ctx, max_out, reasoning, supports_temp, tier]

            existing = ranked.get(short_id)
            if existing is None or tier > existing[0]:
                ranked[short_id] = (tier, tuple_val)

    if not ranked:
        print("Error: parsed 0 valid models from models.dev", file=sys.stderr)
        return 1

    now_unix = int(time.time())
    snapshot_date = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    entries = {k: ranked[k][1] for k in sorted(ranked.keys())}
    payload = {
        "schema_version": 1,
        "snapshot_date": snapshot_date,
        "updated_at_unix": now_unix,
        "source": "models.dev",
        "model_count": len(entries),
        "entries": entries,
    }
    text = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    encoded = text.encode("utf-8")

    if len(encoded) > MAX_SNAPSHOT_BYTES:
        print(
            f"Error: snapshot size {len(encoded)} bytes exceeds {MAX_SNAPSHOT_BYTES} bytes",
            file=sys.stderr,
        )
        return 1
    if PRIVATE_KEY_RE.search(text) or WXID_RE.search(text):
        print("Error: snapshot contains forbidden sensitive pattern", file=sys.stderr)
        return 1

    tmp_path = out_path.with_suffix(".json.tmp")
    tmp_path.write_bytes(encoded)
    tmp_path.replace(out_path)
    print(
        f"Wrote {out_path.relative_to(repo_root).as_posix()}: "
        f"{len(entries)} models, {len(encoded) / 1024:.1f} KiB ({snapshot_date})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
