#!/usr/bin/env python3
"""Drives a scratch Unbrowse node built from a checkout against live shop searches, the way an agent does, and says
whether a search the node has learned answers each new value from its one route, fast.

    python3 -I .contracts/regressions/node_speed_live.py --node <.../debug/unbrowse-node> --dir /tmp/ubsp-x --port 17931 \
        --out <summary.json> [--assert]

For each site it asks the first value (the node learns the search, or calls a route it has), then more values of the
same search. Each ask is timed from the agent's side. Afterwards it counts the route files the node kept for each call.
With --assert it fails unless, for every site whose first ask answered:
  * every later value was answered by a route call (how: called), never learned, walked or confirmed in a browser;
  * all of them by one route, and the node keeps one route file for that call;
  * the later called asks' median time is under 5 s (a direct fetch of the slowest page, Amazon's, takes ~1.6 s).
A site where no ask answered (a wall, a rate limit) is reported and left out, never counted as a pass,
and the run fails if no site answered at all. The node runs from its own folder and port, never the owner's (7788).
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import time
import urllib.request

SITES = [
    ("dynacoretech.com", "products with name and price",
     ["https://dynacoretech.com/search?q=b550", "https://dynacoretech.com/search?q=ddr4+16gb",
      "https://dynacoretech.com/search?q=rtx+5060", "https://dynacoretech.com/search?q=650w",
      "https://dynacoretech.com/search?q=nvme+1tb"]),
    ("bizgram.com", "list products with name and price",
     ["https://bizgram.com/search?q=ryzen+5+5600", "https://bizgram.com/search?q=650w",
      "https://bizgram.com/search?q=ddr4+16gb", "https://bizgram.com/search?q=rtx+5060"]),
    ("www.amazon.sg", "search results with product names and prices in SGD",
     ["https://www.amazon.sg/s?k=ryzen+5+5600", "https://www.amazon.sg/s?k=rx+7600",
      "https://www.amazon.sg/s?k=650w+power+supply"]),
]
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
MAIN_BROWSER = os.path.join(ROOT, "unbrowse-browser", "cli", "target", "debug", "agent-browser")
# The page-code runtime `unbrowse-verify runtime` keeps (Node 25: its permission model is what the sandbox needs).
SIGNING = os.path.expanduser("~/.local/state/unbrowse-verify/runtime/node-v25.9.0-darwin-arm64/bin/node")


def seed(folder, source):
    """Copies what `source` (a node's home, e.g. ~/.unbrowse) knows of the bench's sites into the scratch node's home
    before it starts: their saved routes, cookie jars and browser profiles. Only read from `source`, never written."""
    import glob
    import shutil
    home = os.path.join(folder, "home", "node")
    sites = {s for s, _, _ in SITES}
    names = sites | {s.removeprefix("www.") for s in sites}
    os.makedirs(os.path.join(home, "routes"), exist_ok=True)
    n = 0
    for f in glob.glob(os.path.join(source, "routes", "*.json")):
        try:
            if json.load(open(f)).get("site") in names:
                shutil.copy(f, os.path.join(home, "routes"))
                n += 1
        except Exception:
            pass
    os.makedirs(os.path.join(home, "jars"), exist_ok=True)
    for name in names:
        for f in glob.glob(os.path.join(source, "jars", name + ".json*")):
            shutil.copy(f, os.path.join(home, "jars"))
        prof = os.path.join(source, "profiles", name)
        if os.path.isdir(prof):
            # A profile a running browser holds has links to its live state (Singleton*, RunningChromeVersion): those
            # are left behind, and a file that goes while it is copied is skipped.
            try:
                shutil.copytree(prof, os.path.join(home, "profiles", name), symlinks=True, dirs_exist_ok=True,
                                ignore=shutil.ignore_patterns("Singleton*", "RunningChromeVersion", "*.lock", "LOCK"))
            except shutil.Error as e:
                print(f"SEED_NOTE {name}: {len(e.args[0])} profile files skipped", flush=True)
    print(f"SEEDED {n} routes and the jars and profiles of {sorted(names)} from {source}", flush=True)


def start(node, folder, port, source=None):
    if port == 7788:
        sys.exit("7788 is the owner's port")
    env = dict(os.environ, NODE=node, PORT=str(port), BROWSER_PROGRAM=os.environ.get("BROWSER_PROGRAM", MAIN_BROWSER))
    if os.path.exists(SIGNING):
        env.setdefault("SIGNING_PROGRAM", SIGNING)
    subprocess.run(["rm", "-rf", folder], check=True)
    if source:
        seed(folder, source)
    out = subprocess.run(["sh", os.path.join(ROOT, "test-banks/popular-sites/scratch-node.sh"), folder], env=env,
                         capture_output=True, text=True)
    if out.returncode != 0:
        sys.exit("scratch node did not start: " + out.stderr[-2000:] + out.stdout[-2000:])
    for _ in range(120):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/v1/health", timeout=2)
            return open(os.path.join(folder, "token")).read().strip()
        except Exception:
            time.sleep(1)
    sys.exit("scratch node never answered /v1/health")


def stop(folder):
    pid = os.path.join(folder, "node.pid")
    if os.path.exists(pid):
        subprocess.run(["kill", open(pid).read().strip()], capture_output=True)
    subprocess.run(["pkill", "-f", f"user-data-dir={folder}/home"], capture_output=True)


def do(port, token, goal, url, timeout=300):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "unbrowse_do", "arguments": {"goal": goal, "url": url, "wait_ms": 240000}}}
    req = urllib.request.Request(f"http://127.0.0.1:{port}/mcp", data=json.dumps(body).encode(), method="POST", headers={
        "Authorization": f"Bearer {token}", "content-type": "application/json",
        "accept": "application/json, text/event-stream", "mcp-session-id": "node-speed-bench"})
    began = time.time()
    try:
        raw = urllib.request.urlopen(req, timeout=timeout).read().decode()
    except Exception as e:
        return {"error": str(e)}, time.time() - began
    wall = time.time() - began
    try:
        r = json.loads(raw)
        text = "".join(c.get("text", "") for c in (r.get("result") or {}).get("content", []))
        return json.loads(text), wall
    except Exception:
        return {"error": raw[:500]}, wall


def routes_kept(folder):
    found = {}
    for base in [os.path.join(folder, "home", "node", "routes"), os.path.join(folder, "home", "routes")]:
        if not os.path.isdir(base):
            continue
        for f in os.listdir(base):
            if not f.endswith(".json"):
                continue
            try:
                r = json.load(open(os.path.join(base, f)))
            except Exception:
                continue
            path, _, query = r.get("path", "").partition("?")
            key = f'{r.get("site")} {r.get("method")} {path.rstrip("/")}?{"&".join(sorted(p for p in query.split("&") if p))}'
            found.setdefault(key, []).append(r.get("id"))
    return found


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--node", required=True)
    ap.add_argument("--dir", required=True)
    ap.add_argument("--port", type=int, default=17931)
    ap.add_argument("--out", required=True)
    ap.add_argument("--assert", dest="check", action="store_true")
    ap.add_argument("--seed", help="a node home (e.g. ~/.unbrowse) whose routes, jars and profiles for the sites are copied in first")
    ap.add_argument("--judge", help="judge the rows a run already saved (its --out file), asking no site")
    a = ap.parse_args()
    if a.judge:
        saved = json.load(open(a.judge))
        judge(saved["rows"], saved["routes_per_call"], a.check)
        return
    token = start(a.node, a.dir, a.port, os.path.expanduser(a.seed) if a.seed else None)
    rows = []
    try:
        for site, goal, urls in SITES:
            for i, url in enumerate(urls):
                r, wall = do(a.port, token, goal, url)
                route = (r.get("route") or {}).get("id") if isinstance(r.get("route"), dict) else r.get("route_id")
                ok = bool(r.get("result", {}).get("ok")) if isinstance(r.get("result"), dict) else False
                row = {"site": site, "url": url, "first": i == 0, "how": r.get("how"), "outcome": r.get("outcome"),
                       "route": route, "ok": ok, "node_ms": (r.get("result") or {}).get("ms") if isinstance(r.get("result"), dict) else None,
                       "wall_s": round(wall, 2), "error": (r.get("error") or "")[:200] if isinstance(r.get("error"), str) else r.get("error")}
                rows.append(row)
                print(f'BENCH {site} {url.split("?",1)[-1]:<22} how={row["how"]!s:<8} ok={ok!s:<5} wall={row["wall_s"]:>6}s route={route}', flush=True)
        kept = routes_kept(a.dir)
    finally:
        stop(a.dir)
    summary = {"node": a.node, "rows": rows, "routes_per_call": {k: v for k, v in kept.items()}}
    json.dump(summary, open(a.out, "w"), indent=1)
    judge(rows, kept, a.check)


def judge(rows, kept, check):
    failures, answered = [], 0
    for site, goal, urls in SITES:
        mine = [r for r in rows if r["site"] == site]
        # The first ask that answered is the one that learned or found the search; the values after it are the later
        # ones. A site where no ask answered (a wall, a rate limit, a site down) is reported and left out.
        k = next((i for i, r in enumerate(mine) if r["ok"]), None)
        if k is None:
            print(f"SITE_SKIPPED {site}: no ask answered ({mine[0]['how']}, {mine[0]['outcome']}, {mine[0]['error']})")
            continue
        first, later = mine[k], mine[k + 1:]
        answered += 1
        not_called = [r for r in later if r["how"] != "called"]
        if not_called:
            failures.append(f"{site}: {len(not_called)} of {len(later)} later values not answered by a route call: " + ", ".join(f"{r['url'].split('?',1)[-1]}={r['how']}" for r in not_called))
        ids = {r["route"] for r in later if r["how"] == "called"} | ({first["route"]} if first["route"] else set())
        if len(ids) > 1:
            failures.append(f"{site}: answered by {len(ids)} routes {sorted(ids)}")
        per_call = [v for k, v in kept.items() if k.startswith(site + " ")]
        dup = [v for v in per_call if len(v) > 1]
        if dup:
            failures.append(f"{site}: the node keeps one call as several routes: {dup}")
        called = [r["wall_s"] for r in later if r["how"] == "called"]
        if called and statistics.median(called) >= 5.0:
            failures.append(f"{site}: called asks took a median {statistics.median(called):.2f} s (>= 5 s): {called}")
    print(f"routes per call: {json.dumps({k: len(v) for k, v in kept.items()})}")
    if check:
        if answered == 0:
            print("NODE_SPEED_LIVE_FAIL: no site answered its first ask")
            sys.exit(1)
        if failures:
            for f in failures:
                print("NODE_SPEED_LIVE_FAIL: " + f)
            sys.exit(1)
        print(f"NODE_SPEED_LIVE_OK: {answered} sites answered every later value from one route, fast")


if __name__ == "__main__":
    main()
