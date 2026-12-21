"""Replay checked MCP queries or compare independently graded agent runs."""

import argparse
import json
import subprocess
import time
from collections import defaultdict
from pathlib import Path


def matches(actual, expected):
    """Allow extra object fields, but require exact lists and scalar values."""
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(
            key in actual and matches(actual[key], value) for key, value in expected.items()
        )
    return type(actual) is type(expected) and actual == expected


def replay(binary, root, probes):
    start = time.monotonic()
    with subprocess.Popen(
        [binary, "--mcp", root], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as proc:
        def send(method, params, request_id=None):
            message = dict(jsonrpc="2.0", method=method, params=params)
            if request_id is not None:
                message["id"] = request_id
            print(json.dumps(message), file=proc.stdin, flush=True)
            if request_id is not None:
                raw = proc.stdout.readline()
                reply = json.loads(raw)
                if reply.get("id") != request_id or "error" in reply:
                    raise ValueError(reply)
                return reply["result"], len(raw.encode())

        send("initialize", {"protocolVersion": "2025-11-25"}, 0)
        send("notifications/initialized", {})
        for i, probe in enumerate(probes, 1):
            begin = time.monotonic()
            response, size = send("tools/call", {
                "name": probe["tool"], "arguments": probe["arguments"]
            }, i)
            end = time.monotonic()
            ok = not response.get("isError") and len(response["content"]) == 1
            if ok:
                answer = json.loads(response["content"][0]["text"])
                ok = matches(answer, probe["expect"])
            yield dict(root=root, probe=probe["id"], success=ok, response_bytes=size,
                       ms=round(1000 * (end - begin), 2),
                       **({"startup_ms": round(1000 * (end - start), 2)} if i == 1 else {}))
        proc.stdin.close()


def compare(rows):
    pairs = defaultdict(dict)
    for row in rows:
        key = tuple(row[k] for k in ("repo", "revision", "model", "task", "repeat"))
        mode = row["mode"]
        if mode in pairs[key] or mode not in ("baseline", "mcp"):
            raise ValueError(f"Duplicate or unknown mode for {key}")
        queries = row["queries"]
        reads = row["reads"]
        pairs[key][mode] = dict(
            uncached_tokens=row["input_tokens"] - row["cached_input_tokens"],
            files=len({r["path"] for r in reads}),
            lines=sum(r["end"] - r["start"] + 1 for r in reads),
            queries=len(queries), successes=queries.count(True),
            success_rate=queries.count(True) / len(queries) if queries else None,
            correct=row["verified_correct"],
        )
    for key, pair in pairs.items():
        if len(pair) != 2:
            raise ValueError(f"Unpaired run {key}")
        yield dict(pair=key, **pair)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("jsonl", type=Path)
    parser.add_argument("--root", help="Workspace for replay. Omit to compare agent logs.")
    parser.add_argument("--binary", default="target/release/microlite")
    args = parser.parse_args()
    rows = [json.loads(line) for line in args.jsonl.read_text().splitlines() if line.strip()]
    if not rows:
        parser.error("No records")
    results = replay(args.binary, args.root, rows) if args.root else compare(rows)
    failed = False
    for result in results:
        print(json.dumps(result), flush=True)
        failed |= result.get("success") is False
    raise SystemExit(int(failed))
