#!/usr/bin/env python3
"""The 50-wall sweep, lean: one ask a site for its first value, one for its second, and what each answered.

    python3 sweep.py <shard> <of> <port> <node folder> <out.jsonl>

It asks a scratch node's own /v1/do, the primitive an agent calls: the first ask is the walk through the wall (a
browser is expected), the second is the same route called for a second value (browserless is the point). A site is
`past` when the first ask answers with data and the second answers with data and no browser. Nothing is scored from
the text of an answer; the sample is kept so the data can be read.
"""
import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

BANK = Path(os.environ.get("SWEEP_BANK") or (Path(__file__).resolve().parent / "wall-sites-50.json"))
COLLECTS = int(os.environ.get("SWEEP_COLLECTS", "3"))
COLLECT_WAIT_MS = int(os.environ.get("SWEEP_WAIT_MS", "300000"))
TIMEOUT = 340


def ask(base, token, body, timeout=TIMEOUT):
    request = urllib.request.Request(
        base + "/v1/do",
        method="POST",
        data=json.dumps(body).encode(),
        headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as reply:
            return reply.status, json.loads(reply.read() or b"{}")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read() or b"{}")
        except ValueError:
            return e.code, {"error": "an unreadable refusal"}
    except Exception as e:  # a timeout, a dropped connection: no answer is an answer
        return 0, {"error": f"timeout or no answer: {e}"}


def do(base, token, goal, url):
    status, reply = ask(base, token, {"goal": goal, "url": url})
    for _ in range(COLLECTS):
        if not (200 <= status < 300 and reply.get("how") == "working" and reply.get("ask")):
            break
        status, reply = ask(base, token, {"ask": reply["ask"], "wait_ms": COLLECT_WAIT_MS}, COLLECT_WAIT_MS / 1000 + 40)
    return reply


def said(reply):
    result = reply.get("result") or {}
    route = reply.get("route") or {}
    data = result.get("data")
    sample = json.dumps(data, ensure_ascii=False) if data is not None else ""
    return {
        "how": reply.get("how"),
        "ok": result.get("ok"),
        "browser": result.get("browser"),
        "ms": result.get("ms"),
        "route": route.get("id"),
        "path": (route.get("path") or "")[:160],
        "why": (reply.get("why") or reply.get("error") or result.get("error") or "")[:300],
        "records": len(data) if isinstance(data, list) else None,
        "sample": sample[:400],
    }


def main():
    shard, of, port, folder, out = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3]), Path(sys.argv[4]), Path(sys.argv[5])
    base = f"http://127.0.0.1:{port}"
    token = (folder / "token").read_text().strip()
    cases = json.loads(BANK.read_text())["cases"]
    mine = [c for n, c in enumerate(cases) if n % of == shard]
    with out.open("a") as fh:
        for case in mine:
            started = time.time()
            url1 = case["url"].replace("{q}", urllib.parse.quote(case["values"][0]))
            first = said(do(base, token, case["goal"], url1))
            second = None
            if first["ok"]:
                url2 = case["url"].replace("{q}", urllib.parse.quote(case["values"][1]))
                second = said(do(base, token, case["goal"], url2))
            past = bool(first["ok"] and second and second["ok"] and second["browser"] is False)
            row = {
                "site": case["site"], "wall": case["wall"], "goal": case["goal"],
                "value1": case["values"][0], "value2": case["values"][1] if len(case["values"]) > 1 else None,
                "first": first, "second": second, "past": past, "seconds": round(time.time() - started, 1),
            }
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")
            fh.flush()
            print(f"{case['site']:26} {'PAST' if past else 'no  '} {first['how']}/{first['ok']}/{first['browser']} -> "
                  f"{(second or {}).get('ok')}/{(second or {}).get('browser')} {row['seconds']}s", flush=True)


if __name__ == "__main__":
    main()
