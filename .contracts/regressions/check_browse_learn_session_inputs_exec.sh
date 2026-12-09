#!/usr/bin/env bash
# Standing execution witness: runs the real built unbrowse-node against a local HTTP fixture
# over signed MCP (via the real unb mcp stdio bridge) on a fresh scratch UNBROWSE_HOME
# and proves:
# 1. unbrowse_logins returns uncorrupted vault:<site>:<account> even when a jar cookie equals account.
# 2. unbrowse_call binds a spaced route input sent with literal quotes or snake_case.
# 3. unbrowse_call reply does not replace the walked phrase inside a caller-supplied phrase,
#    and does not mask an IANA timezone cookie value (Asia/Singapore), while still masking a real token cookie.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

MAIN="$ROOT"
if common="$(git -C "$ROOT" rev-parse --git-common-dir 2>/dev/null)" && [[ -n "$common" ]]; then
  case "$common" in
    /*) ;;
    *) common="$ROOT/$common" ;;
  esac
  MAIN="$(cd "$(dirname "$common")" && pwd)"
fi
if [[ ! -d "$ROOT/unbrowse-node/vendor/btls-sys" && -d "$MAIN/unbrowse-node/vendor/btls-sys" ]]; then
  mkdir -p "$ROOT/unbrowse-node/vendor"
  ln -s "$MAIN/unbrowse-node/vendor/btls-sys" "$ROOT/unbrowse-node/vendor/btls-sys"
fi

if [[ -n "${UNBROWSE_NODE_TARGET_DIR:-}" ]]; then
  export CARGO_TARGET_DIR="$UNBROWSE_NODE_TARGET_DIR"
  BIN_DIR="$UNBROWSE_NODE_TARGET_DIR/debug"
else
  BIN_DIR="$ROOT/unbrowse-node/target/debug"
fi

if [[ -n "${UNBROWSE_NODE_BIN:-}" ]]; then
  NODE_BIN="$UNBROWSE_NODE_BIN"
else
  cargo build --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node >/dev/null
  NODE_BIN="$BIN_DIR/unbrowse-node"
fi
test -x "$NODE_BIN"

python3 - "$NODE_BIN" <<'PY'
import http.server
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request

node_bin = sys.argv[1]

def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]

class FixtureHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        qs = urllib.parse.parse_qs(parsed.query)
        q = qs.get("filter_keyword", [""])[0]
        payload = {
            "code": 0,
            "data": {
                "timezone": "Asia/Singapore",
                "echo_secret": "s3cr3tTok99887766",
                "list": [
                    {"name": "Little Green Cafe @ Bukit", "query_echo": q},
                    {"name": "Green Cafe @ West", "query_echo": q},
                ],
            },
        }
        body = json.dumps(payload).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, fmt, *args):
        pass

fixture_port = free_port()
srv = http.server.ThreadingHTTPServer(("127.0.0.1", fixture_port), FixtureHandler)
srv_thread = threading.Thread(target=srv.serve_forever, daemon=True)
srv_thread.start()

tmp = tempfile.mkdtemp(prefix="unb-exec-witness-")
node_proc = None
mcp_proc = None
try:
    fake_home = os.path.join(tmp, "userhome")
    home = os.path.join(tmp, "unbrowse")
    tmpdir = os.path.join(tmp, "tmp")
    os.makedirs(fake_home, exist_ok=True)
    os.makedirs(tmpdir, exist_ok=True)
    os.makedirs(os.path.join(home, "jars"), exist_ok=True)
    os.makedirs(os.path.join(home, "routes"), exist_ok=True)

    node_port = free_port()
    with open(os.path.join(home, "settings.json"), "w") as f:
        json.dump({
            "v": 5,
            "map_while_browsing": True,
            "hold_routes": False,
            "signed_in_calls": True,
            "paused": False,
            "api_port": node_port,
            "storage_gb": 1.0,
            "excluded": [],
            "share_routes": "off",
            "share_notice_seen": True,
            "private_network": False,
            "terms_accepted": "2026-10-29",
            "peer_network": False,
            "light": True,
            "auto_update": False,
            "fetch_browser": False,
            "headless_only": True,
            "passkeys": False,
            "passkeys_never": [],
            "max_fetch_usdc": 0,
            "accept_bearer": True,
        }, f)

    with open(os.path.join(home, "jars", "other.example.json"), "w") as f:
        json.dump({"v": 1, "items": {
            "member_email": "alice@example.org",
            "tz": "Asia/Singapore",
            "sid": "s3cr3tTok99887766",
        }}, f)

    route_url = f"http://127.0.0.1:{fixture_port}/api/venues?filter_keyword={{filter_keyword}}"
    route_doc = {
        "id": "exec111122223333",
        "site": "127.0.0.1",
        "what": "search Green Cafe venues",
        "method": "GET",
        "path": "/api/venues?filter_keyword={filter_keyword}",
        "root": f"http://127.0.0.1:{fixture_port}/",
        "inputs": [
            {"name": "Search venues at City", "secret": False, "default": "Green Cafe"}
        ],
        "given": ["Search venues at City"],
        "session_gave": True,
        "steps": 1,
        "browser_assisted": False,
        "walk_without_fragment": True,
        "write": False,
        "provisional": False,
        "learned_at": 1700000000,
        "graph": {
            "provisional": False,
            "steps": [{
                "exchange": 0,
                "method": "GET",
                "status": 200,
                "url": route_url,
                "needs_browser": False,
                "fields": [{
                    "loc": {"in": "query", "key": "filter_keyword"},
                    "class": "input",
                    "name": "Search venues at City",
                    "secret": False,
                    "default": "Green Cafe"
                }]
            }]
        }
    }
    with open(os.path.join(home, "routes", "exec111122223333.json"), "w") as f:
        json.dump(route_doc, f)

    base = f"http://127.0.0.1:{node_port}"
    env = {
        "HOME": fake_home,
        "UNBROWSE_HOME": home,
        "UNBROWSE_PORT": str(node_port),
        "UNBROWSE_NODE": base,
        "TMPDIR": tmpdir,
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "UNBROWSE_ROOT_KEY_FILE": "1",
        "UNBROWSE_SYSTEM_BROWSERS": "0",
        "UNBROWSE_HEADLESS": "1",
        "UNBROWSE_TELEMETRY": "0",
        "UNBROWSE_REPORTS": "0",
        "TYPESAFE_API_BASE": "http://127.0.0.1:9",
        "TYPESAFE_API_KEY": "placeholder",
        "TYPESAFE_MODEL": "placeholder",
    }

    log_path = os.path.join(tmp, "node.log")
    with open(log_path, "w") as lf:
        node_proc = subprocess.Popen([node_bin], env=env, stdout=lf, stderr=lf)

    deadline = time.time() + 30
    while time.time() < deadline:
        if node_proc.poll() is not None:
            raise RuntimeError(f"node exited early: {open(log_path).read()[-2000:]}")
        try:
            with urllib.request.urlopen(f"{base}/v1/health", timeout=1) as resp:
                if resp.status == 200:
                    break
        except Exception:
            time.sleep(0.2)
    else:
        raise RuntimeError(f"node failed health check: {open(log_path).read()[-2000:]}")

    add_res = subprocess.run(
        [node_bin, "vault", "add", "venues.example", "alice@example.org"],
        text=True,
        capture_output=True,
        env=env,
        timeout=15,
    )
    if add_res.returncode != 0:
        raise RuntimeError(f"vault add failed: {add_res.stdout} {add_res.stderr}")

    import re
    ag_new = subprocess.run([node_bin, "agent", "new", "witness"], text=True, capture_output=True, env=env, timeout=15)
    m = re.search(r"agent token\s+(\d+)", ag_new.stdout + ag_new.stderr)
    if not m:
        raise RuntimeError(f"agent new failed: {ag_new.stdout} {ag_new.stderr}")
    ag_tok = subprocess.run([node_bin, "agent", "token", m.group(1)], stdin=subprocess.DEVNULL, text=True, capture_output=True, env=env, timeout=15)
    mt = re.search(r"(unb_[A-Za-z0-9_.-]+)", ag_tok.stdout + ag_tok.stderr)
    if not mt:
        raise RuntimeError(f"agent token failed: {ag_tok.stdout} {ag_tok.stderr}")
    agent_token = mt.group(1)

    def rpc(rid, method, params):
        req = urllib.request.Request(
            f"{base}/mcp",
            data=json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Accept": "application/json",
                "Authorization": f"Bearer {agent_token}",
            },
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=15) as resp:
            return json.loads(resp.read().decode("utf-8"))

    init = rpc(1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "witness", "version": "1"}})
    assert "result" in init, f"init failed: {init}"

    failures = []
    # 1. unbrowse_logins ref must NOT be corrupted by other.example's cookie.
    logins_r = rpc(2, "tools/call", {"name": "unbrowse_logins", "arguments": {}})
    logins_payload = json.loads(logins_r["result"]["content"][0]["text"])
    refs = [x["ref"] for x in logins_payload.get("logins", [])]
    if "vault:venues.example:alice@example.org" not in refs or any("vault:session:" in r for r in refs):
        failures.append(f"logins_ref_corrupted: {refs}")

    # 2. unbrowse_call with literally quoted spaced key succeeds, preserves timezone & caller phrase, still masks real token.
    q_r = rpc(3, "tools/call", {
        "name": "unbrowse_call",
        "arguments": {
            "route_id": "exec111122223333",
            "browser": "never",
            "fields": ["*"],
            "inputs": {'"Search venues at City"': "Little Green Cafe"},
        },
    })
    q_text = q_r["result"]["content"][0]["text"]
    if q_r["result"].get("isError"):
        failures.append(f"quoted_key_rejected: {q_text}")
    else:
        if "s3cr3tTok99887766" in q_text or "vault:session:other.example:h-" not in q_text:
            failures.append(f"real_token_masking_bad: {q_text}")
        q_data = json.loads(q_text)
        if q_data.get("data", {}).get("data", {}).get("timezone") != "Asia/Singapore":
            failures.append(f"timezone_masked: {q_data.get('data', {}).get('data', {}).get('timezone')}")
        names = [item["name"] for item in q_data.get("data", {}).get("data", {}).get("list", [])]
        if "Little Green Cafe @ Bukit" not in names:
            failures.append(f"walked_phrase_over_masked: {names}")

    # 3. unbrowse_call with snake_case slugified key succeeds.
    s_r = rpc(4, "tools/call", {
        "name": "unbrowse_call",
        "arguments": {
            "route_id": "exec111122223333",
            "browser": "never",
            "fields": ["*"],
            "inputs": {"search_venues_at_city": "Little Green Cafe"},
        },
    })
    s_text = s_r["result"]["content"][0]["text"]
    if s_r["result"].get("isError"):
        failures.append(f"slug_key_rejected: {s_text}")
    else:
        s_data = json.loads(s_text)
        if s_data.get("data", {}).get("data", {}).get("list", [{}])[0].get("query_echo") != "Little Green Cafe":
            failures.append(f"wrong_query_echo: {s_text}")

    # 4. unbrowse_call with exact key also verifies timezone & walked-phrase checks even when (2) fails.
    e_r = rpc(5, "tools/call", {
        "name": "unbrowse_call",
        "arguments": {
            "route_id": "exec111122223333",
            "browser": "never",
            "fields": ["*"],
            "inputs": {"Search venues at City": "Little Green Cafe"},
        },
    })
    e_text = e_r["result"]["content"][0]["text"]
    if e_r["result"].get("isError"):
        failures.append(f"exact_key_rejected: {e_text}")
    else:
        e_data = json.loads(e_text)
        if e_data.get("data", {}).get("data", {}).get("timezone") != "Asia/Singapore":
            failures.append(f"exact_timezone_masked: {e_data.get('data', {}).get('data', {}).get('timezone')}")
        names = [item["name"] for item in e_data.get("data", {}).get("data", {}).get("list", [])]
        if "Little Green Cafe @ Bukit" not in names:
            failures.append(f"exact_walked_phrase_over_masked: {names}")

    if failures:
        for item in failures:
            print(f"EXEC_WITNESS_FAIL: {item}", file=sys.stderr)
        sys.exit(1)

    print("BROWSE_LEARN_SESSION_INPUTS_EXEC_OK logins_refs_clean=1 quoted_key=1 slug_key=1 tz=Asia/Singapore phrase_unmasked=1 token_masked=1")
finally:
    if mcp_proc is not None:
        mcp_proc.terminate()
        try:
            mcp_proc.wait(timeout=3)
        except Exception:
            mcp_proc.kill()
    if node_proc is not None:
        node_proc.terminate()
        try:
            node_proc.wait(timeout=5)
        except Exception:
            node_proc.kill()
    srv.shutdown()
    shutil.rmtree(tmp, ignore_errors=True)
PY
