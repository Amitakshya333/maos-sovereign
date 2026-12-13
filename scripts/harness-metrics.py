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
            "select coalesce(r.route_kind, '<null>'), r.status, r.created_at, "
            "r.finished_at, r.updated_at, r.state_json, coalesce(r.prompt, ''), "
            "coalesce(t.title, '') "
            "from ring_runs r left join ring_threads t on t.thread_id = r.thread_id"
        ).fetchall()

    def is_probe(goal, title):
        marker = f"{goal}\n{title}".lower()
        return "[qa-probe]" in marker or "[probe]" in marker

    by_route_all = {}
    by_route_genuine = {}
    probe_counts = {"completed": 0, "partial": 0, "failed": 0, "other": 0}
    model_calls_genuine = []
    wall_secs_genuine = []
    for route, status, created, finished, updated, state_json, goal, title in rows:
        if since is not None:
            created_dt = parse_ts(created)
            if created_dt is not None and created_dt < since:
                continue
        probe = is_probe(goal, title)
        targets = [by_route_all] if probe else [by_route_all, by_route_genuine]
        for container in targets:
            bucket = container.setdefault(route, {"completed": 0, "partial": 0, "failed": 0})
            bucket[status] = bucket.get(status, 0) + 1
        if probe:
            if status in probe_counts:
                probe_counts[status] += 1
            else:
                probe_counts["other"] += 1
            continue
        try:
            state = json.loads(state_json or "{}")
        except (json.JSONDecodeError, TypeError):
            state = {}
        calls = state.get("model_calls")
        if isinstance(calls, (int, float)):
            model_calls_genuine.append(calls)
        end = parse_ts(finished) or parse_ts(updated)
        start = parse_ts(created)
        if start is not None and end is not None and end >= start:
            wall_secs_genuine.append((end - start).total_seconds())

    def print_route_table(heading, container):
        print(f"== {heading} ==")
        if not container:
            print("  no runs in scope")
            return
        for route in sorted(container):
            b = container[route]
            total = sum(b.values())
            print(
                "  route=%s completed=%d partial=%d failed=%d total=%d partial%%=%.1f" % (
                    route, b.get("completed", 0), b.get("partial", 0),
                    b.get("failed", 0), total, pct(b.get("partial", 0), total))
            )

    print_route_table("route outcomes (all)", by_route_all)
    print_route_table("genuine route outcomes (excluding [QA-PROBE])", by_route_genuine)
    probe_total = sum(probe_counts.values())
    print(f"== tagged probes ([QA-PROBE]) == total={probe_total} completed={probe_counts['completed']} partial={probe_counts['partial']} failed={probe_counts['failed']} other={probe_counts['other']}")
    summarize("genuine model_calls per run", model_calls_genuine)
    summarize("genuine run wall time (s)", wall_secs_genuine)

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
