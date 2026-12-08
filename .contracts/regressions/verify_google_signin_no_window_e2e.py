#!/usr/bin/env python3
"""Sign in with Google goes past the email step on a real node, with no one asked.

Drives a scratch node (test-banks/popular-sites/scratch-node.sh) as an agent does, through its MCP tool
`unbrowse_browse`: opens eatigo.com, opens its sign-in, clicks Google's button, types an address on Google's sign-in and
presses Next. Google refuses a browser with no window there ("This browser or app may not be secure",
/signin/rejected). Passes when the node says it launched the site's browser again in a window
(`outcome_from: browse.refused_no_window`) and the same steps, taken again, reach the account's own check rather than
the refusal. Fails when the refusal is where the session stays, as it did on 4 December 2026.

    GSI_EMAIL=<an address Google knows> python3 -I .contracts/regressions/verify_google_signin_no_window_e2e.py <scratch-node-folder> <port>

Types no password. Never the owner's node: port 7788 is refused.
"""
import json
import os
import re
import sys
import time
import urllib.request

SITE = "eatigo.com"
PAGE = "https://eatigo.com/sg/singapore/en"
GOAL = "sign in to eatigo with google"


def main() -> int:
    folder, port = sys.argv[1], sys.argv[2]
    if port == "7788":
        print("7788 is the owner's node")
        return 2
    email = os.environ.get("GSI_EMAIL", "").strip()
    if "@" not in email:
        print("GSI_EMAIL is the address to type on Google's sign-in")
        return 2
    token = open(f"{folder}/token").read().strip()
    session = "gsi-no-window-e2e"
    replies: list[dict] = []

    def browse(*words: str) -> dict:
        args = {"do": list(words), "site": SITE, "session": session, "goal": GOAL}
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "unbrowse_browse", "arguments": args}}).encode()
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/mcp",
            data=body,
            headers={"Authorization": f"Bearer {token}", "content-type": "application/json", "accept": "application/json, text/event-stream", "mcp-session-id": session},
        )
        raw = urllib.request.urlopen(req, timeout=240).read().decode()
        if raw.lstrip().startswith("event:") or "\ndata:" in raw or raw.startswith("data:"):
            raw = "".join(line[5:] for line in raw.splitlines() if line.startswith("data:"))
        result = json.loads(raw).get("result") or {}
        text = "".join(c.get("text", "") for c in result.get("content", []))
        try:
            out = json.loads(text)
        except ValueError:
            out = {"output": text}
        if result.get("isError"):
            out.setdefault("error", text)
        shown = words if words[0] != "fill" else (words[0], words[1], "<address>")
        said = str(out.get("output", out.get("error", ""))).replace(email, "<address>")
        print(f"> {' '.join(shown)[:50]}: outcome={out.get('outcome')} from={out.get('outcome_from')} output={said[:200]!r}")
        replies.append(out)
        return out

    def ref_of(pattern: str, tries: int = 4) -> str:
        for _ in range(tries):
            snap = browse("snapshot", "-i")
            m = re.search(pattern + r'[^\n]*\[ref=(e\d+)', str(snap.get("output", "")))
            if m:
                return m.group(1)
            time.sleep(2)
        raise SystemExit(f"FAIL: no element like {pattern!r} in the snapshot")

    def to_googles_next() -> str:
        """The site's page to Google's sign-in, the address typed and Next pressed: where the session's page is then."""
        browse("open", PAGE)
        browse("wait", "3000")
        browse("click", ref_of(r'button "Login / Sign Up"'))
        browse("wait", "2000")
        browse("frame", ref_of(r'Iframe "Sign in with Google Button"'))
        browse("click", ref_of(r'button "Sign in with Google'))
        browse("wait", "3000")
        browse("fill", ref_of(r'textbox "Email or phone"'), email)
        browse("click", ref_of(r'button "Next"'))
        browse("wait", "5000")
        return str(browse("get", "url").get("output", "")).strip()

    first = to_googles_next()
    print(f"first try ends at: {first.split('?')[0]}")
    relaunched = any(r.get("outcome_from") == "browse.refused_no_window" for r in replies)
    print(f"node relaunched the site's browser in a window: {relaunched}")
    if not relaunched:
        print("FAIL: Google's refusal of a browser with no window was not acted on")
        return 1
    second = to_googles_next()
    print(f"second try ends at: {second.split('?')[0]}")
    if second.startswith("https://accounts.google.com/") and "/signin/rejected" not in second and "/signin/identifier" not in second:
        print("PASS: in a window, Google took the address and went on to the account's own check")
        return 0
    print("FAIL: the retried sign-in did not get past Google's email step")
    return 1


if __name__ == "__main__":
    sys.exit(main())
