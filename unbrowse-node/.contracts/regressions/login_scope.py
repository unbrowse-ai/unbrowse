"""Exercise the actual node and its stdio client with two synthetic login labels."""
import json
import os
from pathlib import Path
import socket
import subprocess as sp
import tempfile
import time

bins = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
node = bins / "unbrowse-node"
cli = bins / "unb"
with tempfile.TemporaryDirectory() as tmp, socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    port = str(sock.getsockname()[1])
    sock.close()
    home = Path(tmp) / ".unbrowse"
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("UNBROWSE_")}
    env.update(HOME=tmp, UNBROWSE_HOME=str(home), UNBROWSE_ROOT_KEY_FILE="1",
               UNBROWSE_PORT=port, UNBROWSE_NODE="http://127.0.0.1:" + port)
    sites = ["facebook.com", "unrelated.example"]
    (home / "vault.json").write_text(json.dumps([
        dict(site=site, account="fixture", kind="stored", created=0) for site in sites]))
    proc = sp.Popen([node], env=env, stdout=sp.DEVNULL, stderr=sp.DEVNULL)
    try:
        for _ in range(100):
            assert proc.poll() is None, "scratch node exited"
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", int(port))) == 0:
                    break
            time.sleep(.2)
        else:
            raise RuntimeError("scratch node did not start")
        for _ in range(60):
            if sp.run([node, "agent", "token"], env=env, stdout=sp.DEVNULL, stderr=sp.DEVNULL).returncode == 0:
                break
            time.sleep(.5)
        else:
            raise RuntimeError("scratch agent not ready")

        def lookup(args):
            messages = [
                dict(id=1, method="initialize", params=dict(protocolVersion="2025-06-18", capabilities={}, clientInfo=dict(name="scope", version="1"))),
                dict(method="notifications/initialized"),
                dict(id=2, method="tools/call", params=dict(name="unbrowse_logins", arguments=args))]
            data = "".join(json.dumps(dict(jsonrpc="2.0", **m)) + "\n" for m in messages)
            out = sp.check_output([cli, "mcp", "--agent", "first"], input=data, text=True, env=env, timeout=30)
            reply = next(r["result"] for r in map(json.loads, out.splitlines()) if r.get("id") == 2)
            assert not reply.get("isError"), "MCP call failed"
            return json.loads(reply["content"][0]["text"])
        def labels(reply):
            return [x["site"] for x in reply["logins"] if x["ref"].endswith(":fixture")]
        assert labels(lookup({})) == sites, "fixture missing"
        found = lookup({"site":"www.facebook.com"})
        print("MCP synthetic site labels:", labels(found), flush=True)
        assert labels(found) == sites[:1], "site request returned unrelated labels"
        assert lookup({"site":"absent.invalid"})["logins"] == []
        assert labels(json.loads(sp.check_output([cli,"logins","--site","facebook.com"], env=env))) == sites[:1]
        print("MCP scoped, empty, unfiltered and CLI checks passed")
    finally:
        proc.terminate()
        proc.wait(timeout=10)
