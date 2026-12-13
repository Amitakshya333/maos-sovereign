#!/usr/bin/env python3
"""Phase 1 harness metrics (read-only).

Reads ring_runs + llama-server.log and prints partial/failure rates by
route, LLM calls per run, run wall time, and server restart/swap counts.
Real numbers only: every figure comes straight from the files above.
"""
import argparse
import json
import os
import re
import sqlite3
import statistics
import sys
from datetime import datetime, timezone


def default_db():
    base = os.environ.get("LOCALAPPDATA", "")
    return os.path.join(base, "MAOS-Sovereign", "ring", "ring.sqlite")


def default_log():
    base = os.environ.get("LOCALAPPDATA", "")
    return os.path.join(base, "MAOS-Sovereign", "llama-server.log")


def parse_args():
    p = argparse.ArgumentParser(description="Phase 1 harness metrics (read-only)")
    p.add_argument("--db", default=default_db(), help="path to ring.sqlite")
    p.add_argument("--log", default=default_log(), help="path to llama-server.log")
    p.add_argument("--since", default=None,
                   help="ISO timestamp; only include runs created at/after it")
    return p.parse_args()


def parse_ts(raw):
    if not raw:
        return None
    try:
        text = raw.strip()
        if text.endswith("Z"):
            text = text[:-1] + "+00:00"
        dt = datetime.fromisoformat(text)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        return dt
    except ValueError:
        return None


def pct(part, total):
    return 100.0 * part / total if total else 0.0


def summarize(label, values):
    if not values:
        print(f"  {label}: n=0")
        return
    ordered = sorted(values)
    n = len(ordered)
    p50 = ordered[min(n - 1, int(0.50 * n))]
    p90 = ordered[min(n - 1, int(0.90 * n))]
    mean = statistics.fmean(ordered)
    print(f"  {label}: n={n} p50={p50} p90={p90} mean={mean:.1f}")


def main():
    args = parse_args()
    since = parse_ts(args.since) if args.since else None

    print(f"db: {args.db}")
    print(f"log: {args.log}")
    print(f"since: {args.since or '-'}")

    print("== route outcomes ==")
    try:
        db = sqlite3.connect("file:%s?mode=ro" % args.db, uri=True)
    except sqlite3.Error as exc:
        print(f"  cannot open db (read-only): {exc}")
        return 1
    with db:
        rows = db.execute(
            "select coalesce(route_kind, '<null>'), status, created_at, "
            "finished_at, updated_at, state_json from ring_runs"
        ).fetchall()

    by_route = {}
    model_calls = []
    wall_secs = []
    for route, status, created, finished, updated, state_json in rows:
        if since is not None:
            created_dt = parse_ts(created)
            if created_dt is not None and created_dt < since:
                continue
        bucket = by_route.setdefault(route, {"completed": 0, "partial": 0, "failed": 0})
        if status in bucket:
            bucket[status] += 1
        else:
            bucket[status] = bucket.get(status, 0) + 1
        try:
            state = json.loads(state_json or "{}")
        except (json.JSONDecodeError, TypeError):
            state = {}
        calls = state.get("model_calls")
        if isinstance(calls, (int, float)):
            model_calls.append(calls)
        end = parse_ts(finished) or parse_ts(updated)
        start = parse_ts(created)
        if start is not None and end is not None and end >= start:
            wall_secs.append((end - start).total_seconds())

    if not by_route:
        print("  no runs in scope")
    for route in sorted(by_route):
        b = by_route[route]
        total = b.get("completed", 0) + b.get("partial", 0) + b.get("failed", 0)
        other = sum(v for k, v in b.items() if k not in ("completed", "partial", "failed"))
        total += other
        print(
            "  route=%s completed=%d partial=%d failed=%d total=%d partial%%=%.1f" % (
                route, b.get("completed", 0), b.get("partial", 0),
                b.get("failed", 0), total, pct(b.get("partial", 0), total))
        )
    summarize("model_calls per run", model_calls)
    summarize("run wall time (s)", wall_secs)

    print("== llama-server.log ==")
    try:
        with open(args.log, "r", encoding="utf-8", errors="replace") as fh:
            lines = fh.readlines()
    except OSError as exc:
        print(f"  cannot read log: {exc}")
        return 1

    requests = sum(1 for ln in lines if "launch_slot_" in ln)
    real_trunc = [ln for ln in lines if re.search(r"truncated\s*=\s*[1-9]", ln)]
    loads = []
    for ln in lines:
        m = re.search(r"load_model:\s+loading model\s+'([^']+)'", ln)
        if m:
            loads.append(m.group(1).replace("\\", "/").split("/")[-1])
    swaps = [
        (prev, nxt)
        for prev, nxt in zip(loads, loads[1:])
        if prev != nxt
    ]
    print(f"  requests (launch_slot_): {requests}")
    print(f"  real truncations (truncated = [^0]): {len(real_trunc)}")
    for ln in real_trunc[:5]:
        print(f"    {ln.strip()[:160]}")
    print(f"  model loads: {len(loads)} distinct={len(set(loads))} swaps={len(swaps)}")
    for prev, nxt in swaps[:10]:
        print(f"    {prev} -> {nxt}")
    restarts = sum(1 for ln in lines if "listening on http" in ln)
    print(f"  server starts (listening on): {restarts}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
