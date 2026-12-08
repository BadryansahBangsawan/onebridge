#!/usr/bin/env python3
"""Real-provider latency harness (round 5).

Sends N tiny chat requests to an OpenAI-compatible base URL and prints p50/p95 of
time-to-first-token (TTFT) and total time, measured by the client. When the base URL is a
OneBridge instance, it also reads each request's timeline from the admin API and splits
the TTFT into OneBridge's own time before the provider call (`pre_ms`) and the provider
call up to the first committed event (`upstream_ms`, i.e. what a direct client pays).

Stdlib only, so it runs on bbserver and the Mac as is. The API key is read from an
environment variable (never pass it on the command line). Stops at the first quota or
ban answer so tests do not burn the owner's accounts.

    OB_KEY=... scripts/latency.py --base http://127.0.0.1:20140/p/freepi/v1 \
        --model deepseek-v4.1-flash --n 20 --stream --label freepi/b \
        --admin http://127.0.0.1:20140
"""

import argparse
import http.client
import json
import os
import statistics
import sys
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor

STOP_CODES = {401, 402, 403, 429}


def pct(values, q):
    if not values:
        return None
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, round(q * (len(ordered) - 1))))
    return ordered[index]


def one(args, key):
    url = urllib.parse.urlsplit(args.base.rstrip("/") + "/chat/completions")
    conn_cls = http.client.HTTPSConnection if url.scheme == "https" else http.client.HTTPConnection
    body = {
        "model": args.model,
        "messages": [{"role": "user", "content": args.prompt}],
        "max_tokens": args.max_tokens,
        "stream": args.stream,
    }
    if args.tools:
        body["tools"] = [
            {
                "type": "function",
                "function": {
                    "name": "get_time",
                    "description": "Current time in a city",
                    "parameters": {
                        "type": "object",
                        "properties": {"city": {"type": "string"}},
                        "required": ["city"],
                    },
                },
            }
        ]
        body["messages"][0]["content"] = "What time is it in Jakarta? Use the tool."
    payload = json.dumps(body).encode()
    headers = {"Content-Type": "application/json", "Authorization": f"Bearer {key}"}
    start = time.perf_counter()
    conn = conn_cls(url.netloc, timeout=args.timeout)
    try:
        conn.request("POST", url.path, payload, headers)
        resp = conn.getresponse()
        request_id = resp.getheader("x-onebridge-request-id")
        ttft = None
        text = []
        tool_call = False
        if resp.status != 200:
            raw = resp.read().decode(errors="replace")
            return {"ok": False, "status": resp.status, "error": raw[:200], "id": request_id,
                    "total_ms": (time.perf_counter() - start) * 1000}
        if args.stream:
            for line in resp:
                if not line.startswith(b"data:"):
                    continue
                data = line[5:].strip()
                if data == b"[DONE]":
                    break
                try:
                    chunk = json.loads(data)
                except ValueError:
                    continue
                for choice in chunk.get("choices") or []:
                    delta = choice.get("delta") or {}
                    piece = delta.get("content") or delta.get("reasoning_content")
                    if delta.get("tool_calls"):
                        tool_call = True
                        piece = piece or "<tool>"
                    if piece:
                        if ttft is None:
                            ttft = (time.perf_counter() - start) * 1000
                        text.append(piece)
        else:
            raw = resp.read()
            ttft = (time.perf_counter() - start) * 1000
            doc = json.loads(raw)
            message = (doc.get("choices") or [{}])[0].get("message") or {}
            tool_call = bool(message.get("tool_calls"))
            text.append(message.get("content") or message.get("reasoning_content") or "")
        total = (time.perf_counter() - start) * 1000
        answered = bool("".join(text).strip()) or tool_call
        return {"ok": answered, "status": 200, "id": request_id, "ttft_ms": ttft,
                "total_ms": total, "tool_call": tool_call,
                "error": None if answered else "empty answer"}
    except Exception as error:  # noqa: BLE001 - the harness records every failure
        return {"ok": False, "status": 0, "error": str(error)[:200],
                "total_ms": (time.perf_counter() - start) * 1000}
    finally:
        conn.close()


def split(admin, request_id):
    """pre_ms / upstream_ms from the request timeline; None when not available."""
    if not admin or not request_id:
        return None, None
    for _ in range(5):
        pre, upstream = _split_once(admin, request_id)
        if pre is not None:
            return pre, upstream
        time.sleep(0.3)
    return None, None


def _split_once(admin, request_id):
    try:
        url = urllib.parse.urlsplit(admin.rstrip("/") + "/api/admin/requests/" + request_id)
        conn = http.client.HTTPConnection(url.netloc, timeout=10)
        conn.request("GET", url.path)
        doc = json.loads(conn.getresponse().read())
        doc = doc.get("data", doc)
        events = doc.get("timeline") or []
        attempts = [e["ts_ms"] for e in events if e.get("kind") == "attempt"]
        commits = [e["ts_ms"] for e in events if e.get("kind") == "commit"]
        ttft = doc.get("ttft_ms")
        if not attempts or not commits or ttft is None:
            return None, None
        start = commits[0] - ttft
        return attempts[0] - start, commits[0] - attempts[-1]
    except Exception:  # noqa: BLE001
        return None, None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--label", default="")
    parser.add_argument("--n", type=int, default=10)
    parser.add_argument("--parallel", type=int, default=1, choices=[1, 2])
    parser.add_argument("--stream", action="store_true")
    parser.add_argument("--tools", action="store_true")
    parser.add_argument("--prompt", default="Reply with OK")
    parser.add_argument("--max-tokens", type=int, default=64)
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--key-env", default="OB_KEY")
    parser.add_argument("--admin", default=None, help="OneBridge base for the timeline split (loopback)")
    parser.add_argument("--json", action="store_true", help="print raw rows as JSON lines too")
    args = parser.parse_args()
    if args.n > 20:
        sys.exit("N is capped at 20 per cell to save quota")
    key = os.environ.get(args.key_env)
    if not key:
        sys.exit(f"set {args.key_env}")

    rows = []
    stopped = None
    with ThreadPoolExecutor(max_workers=args.parallel) as pool:
        remaining = args.n
        while remaining > 0 and stopped is None:
            batch = min(args.parallel, remaining)
            for row in pool.map(lambda _: one(args, key), range(batch)):
                row["pre_ms"], row["upstream_ms"] = split(args.admin, row.get("id"))
                rows.append(row)
                if args.json:
                    print(json.dumps(row), file=sys.stderr)
                if row["status"] in STOP_CODES:
                    stopped = f"HTTP {row['status']}: {row['error']}"
            remaining -= batch

    good = [r for r in rows if r["ok"]]

    def fmt(values):
        values = [v for v in values if v is not None]
        if not values:
            return "-"
        return f"{pct(values, 0.5):.0f}/{pct(values, 0.95):.0f}"

    mode = ("stream" if args.stream else "json") + ("+tools" if args.tools else "")
    errors = sorted({f"{r['status']}:{(r.get('error') or '')[:60]}" for r in rows if not r["ok"]})
    print(
        f"| {args.label or args.base} | {args.model} | {mode} | {len(good)}/{len(rows)} "
        f"| {fmt([r.get('ttft_ms') for r in good])} | {fmt([r['total_ms'] for r in good])} "
        f"| {fmt([r.get('pre_ms') for r in good])} | {fmt([r.get('upstream_ms') for r in good])} "
        f"| {'; '.join(errors) or '-'} |"
    )
    if args.n and good and all(r.get("pre_ms") is not None for r in good):
        overhead = [r["ttft_ms"] - r["upstream_ms"] for r in good if r.get("ttft_ms") is not None]
        print(f"  overhead (client TTFT - upstream) p50/p95 ms: {fmt(overhead)}"
              f"  mean {statistics.mean(overhead):.1f}")
    if stopped:
        print(f"  STOPPED: {stopped}")


if __name__ == "__main__":
    main()
