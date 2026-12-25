#!/usr/bin/env python3
"""A site's "Sign in with Google" window reaches the agent, on a real node, in Chrome.

Drives a scratch node (test-banks/popular-sites/scratch-node.sh) as an agent does, through its MCP tool
`unbrowse_browse`: opens eatigo.com, opens its sign-in dialog, clicks Google's button inside Google's own frame,
then asks where the session is. Passes when the session's page is Google's sign-in (accounts.google.com); fails when
the node answers that the click changed nothing, as it did on 4 December 2026 with FedCM on.

    python3 -I .contracts/regressions/verify_gsi_signin_window_e2e.py <scratch-node-folder> <port>

Never the owner's node: port 7788 is refused.
"""
import json
import re
import sys
import urllib.request

SITE = "eatigo.com"
PAGE = "https://eatigo.com/sg/singapore/en"


def main() -> int:
    folder, port = sys.argv[1], sys.argv[2]
    if port == "7788":
        print("7788 is the owner's node")
        return 2
    token = open(f"{folder}/token").read().strip()
    session = "gsi-e2e"

    def browse(*words: str, goal: str = "sign in to eatigo with google") -> dict:
        args = {"do": list(words), "site": SITE, "session": session, "goal": goal}
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "unbrowse_browse", "arguments": args}}).encode()
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/mcp",
            data=body,
            headers={
                "Authorization": f"Bearer {token}",
                "content-type": "application/json",
                "accept": "application/json, text/event-stream",
                "mcp-session-id": session,
            },
        )
        raw = urllib.request.urlopen(req, timeout=180).read().decode()
        if raw.lstrip().startswith("event:") or "\ndata:" in raw or raw.startswith("data:"):
            raw = "".join(line[5:] for line in raw.splitlines() if line.startswith("data:"))
        reply = json.loads(raw)
        result = reply.get("result") or {}
        text = "".join(c.get("text", "") for c in result.get("content", []))
        try:
            out = json.loads(text)
        except ValueError:
            out = {"output": text}
        if result.get("isError"):
            out.setdefault("error", text)
        print(f"> {' '.join(words)[:60]}: outcome={out.get('outcome')} needs_owner={out.get('needs_owner')} output={str(out.get('output', out.get('error', '')))[:160]!r}")
        return out

    def ref_of(snapshot: str, pattern: str) -> str:
        m = re.search(pattern + r'[^\n]*\[ref=(e\d+)', snapshot)
        if not m:
            raise SystemExit(f"FAIL: no element like {pattern!r} in the snapshot")
        return m.group(1)

    browse("open", PAGE)
    browse("wait", "3000")
    login = ref_of(browse("snapshot", "-i")["output"], r'button "Login / Sign Up"')
    browse("click", login)
    browse("wait", "2000")
    frame = ref_of(browse("snapshot", "-i")["output"], r'Iframe "Sign in with Google Button"')
    browse("frame", frame)
    button = ref_of(browse("snapshot", "-i")["output"], r'button "Sign in with Google')
    clicked = browse("click", button)
    browse("wait", "3000")
    where = browse("get", "url")["output"].strip()
    print(f"click reply: needs_owner={clicked.get('needs_owner')} outcome={clicked.get('outcome')}")
    print(f"session page after the click: {where}")
    if where.startswith("https://accounts.google.com/") and not clicked.get("needs_owner"):
        print("PASS: the agent's session is in Google's sign-in window")
        return 0
    print("FAIL: the agent's session never reached Google's sign-in window")
    return 1


if __name__ == "__main__":
    sys.exit(main())
