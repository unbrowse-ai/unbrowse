#!/usr/bin/env python3
"""Regression test for Default Simple Mode across unbrowse-core surfaces."""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def read(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def extract_fn(src: str, fn_sig: str) -> str:
    idx = src.find(fn_sig)
    assert idx != -1, f"Could not find `{fn_sig}`"
    brace = src.find("{", idx)
    assert brace != -1, f"Could not find opening brace for `{fn_sig}`"
    depth = 0
    for i in range(brace, len(src)):
        if src[i] == "{":
            depth += 1
        elif src[i] == "}":
            depth -= 1
            if depth == 0:
                return src[idx : i + 1]
    raise AssertionError(f"Unclosed function `{fn_sig}`")


def strip_comments(src: str) -> str:
    lines = []
    for line in src.splitlines():
        # Strip // comments outside string literals (simple heuristic for Zig/Rust)
        in_str = False
        esc = False
        out = []
        i = 0
        while i < len(line):
            ch = line[i]
            if esc:
                out.append(ch)
                esc = False
                i += 1
                continue
            if ch == "\\" and in_str:
                out.append(ch)
                esc = True
                i += 1
                continue
            if ch == '"':
                in_str = not in_str
                out.append(ch)
                i += 1
                continue
            if not in_str and ch == "/" and i + 1 < len(line) and line[i + 1] == "/":
                break
            out.append(ch)
            i += 1
        lines.append("".join(out))
    return "\n".join(lines)


def split_before_advanced(fn_body: str) -> str:
    """Return the portion of a Zig function body that runs when !a.advanced().

    Works whether the function returns early on `if (!a.advanced()) return;`
    or wraps advanced code in `if (a.advanced()) { ... }`.
    """
    code = strip_comments(fn_body)
    # Remove any `if (a.advanced()) { ... }` blocks and `if (a.advanced()) <stmt>;`
    out = []
    i = 0
    while i < len(code):
        if code.startswith("if (!a.advanced()) return;", i):
            break
        if code.startswith("if (a.advanced())", i):
            j = i + len("if (a.advanced())")
            while j < len(code) and code[j] in " \t\n\r":
                j += 1
            if j < len(code) and code[j] == "{":
                depth = 0
                while j < len(code):
                    if code[j] == "{":
                        depth += 1
                    elif code[j] == "}":
                        depth -= 1
                        if depth == 0:
                            j += 1
                            break
                    j += 1
                i = j
                continue
            else:
                semi = code.find(";", j)
                i = semi + 1 if semi != -1 else len(code)
                continue
        out.append(code[i])
        i += 1
    return "".join(out)


failures = []


def check(cond: bool, msg: str) -> None:
    if not cond:
        failures.append(msg)


# 1. settings.zig
settings_src = read("unbrowse-node/window/src/screens/settings.zig")
settings_view = extract_fn(settings_src, "pub fn view(")
settings_simple = split_before_advanced(settings_view)
check(
    "Make money sharing your APIs" in settings_src,
    "settings.zig: missing Simple Mode 'Make money sharing your APIs' toggle",
)
check(
    "Advanced mode" in settings_src,
    "settings.zig: missing 'Advanced mode' toggle",
)
for forbidden_in_simple in [
    "Join the peer network",
    "Serve routes for others",
    "Answer bounties for me",
    "Launching your entries' coins",
    "Agent API port",
    "remote(a, c)",
    "sharing(a, c",
    "cardCodes(",
    "browser(a, c)",
    "security(a, c)",
    "devBuy(",
    "Map while browsing",
    "Reach private networks",
    "~/.unbrowse/settings.json",
]:
    check(
        forbidden_in_simple not in settings_simple,
        f"settings.zig: `{forbidden_in_simple}` is exposed in Simple Mode (must be gated behind a.advanced())",
    )

# 2. wallet.zig
wallet_src = read("unbrowse-node/window/src/screens/wallet.zig")
wallet_view = extract_fn(wallet_src, "pub fn view(")
wallet_simple = split_before_advanced(wallet_view)
earnings_fn = extract_fn(wallet_src, "fn earningsSummary(")
earnings_simple = split_before_advanced(earnings_fn)

check(
    "Balance" in wallet_simple and "Add funds" in wallet_simple,
    "wallet.zig: Simple Mode must show Balance and Add funds",
)
check(
    "Cash out" in earnings_simple,
    "wallet.zig: Simple Mode must show Cash out",
)
for forbidden in [
    "Already have USDC?",
    "Arc network",
    "advancedFold(",
    "routeCoins(",
    "withdrawPanel(",
    "details(",
    "identity(",
]:
    check(
        forbidden not in wallet_simple,
        f"wallet.zig: `{forbidden}` is exposed in Simple Mode (must be gated behind a.advanced())",
    )
for forbidden in ["Route coins", "UNB"]:
    check(
        forbidden not in earnings_simple,
        f"wallet.zig: earningsSummary exposes `{forbidden}` in Simple Mode (must be gated behind a.advanced())",
    )

# 3. vault.zig & app.zig
app_src = read("unbrowse-node/window/src/app.zig")
check(
    '"Logins & Cards"' in app_src,
    "app.zig: sidebar label must be 'Logins & Cards'",
)
check(
    '"Vault",' not in app_src,
    "app.zig: stale sidebar label 'Vault' still present",
)

vault_src = read("unbrowse-node/window/src/screens/vault.zig")
vault_view = extract_fn(vault_src, "pub fn view(")
vault_simple = split_before_advanced(vault_view)
add_login_fn = extract_fn(vault_src, "fn addLogin(")
add_login_simple = split_before_advanced(add_login_fn)

check(
    "Signed-in sites" in vault_simple,
    "vault.zig: Simple Mode must say 'Signed-in sites'",
)
check(
    "Live sessions on this node" not in vault_simple,
    "vault.zig: Simple Mode must not say 'Live sessions on this node'",
)
check(
    '"Rotate"' not in vault_simple,
    "vault.zig: 'Rotate' must be gated behind a.advanced()",
)
check(
    "Derived password" not in add_login_simple,
    "vault.zig: 'Derived password' in addLogin must be gated behind a.advanced()",
)

# 4. hands.zig
hands_src = strip_comments(read("unbrowse-node/window/src/screens/hands.zig"))
check(
    "unbrowse_browse" not in hands_src,
    "hands.zig: exposes raw 'unbrowse_browse' in user-facing text",
)
check(
    "vault:{s}:{s}" not in hands_src,
    "hands.zig: exposes raw 'vault:{s}:{s}' in user-facing text",
)

# 5. commands.rs
commands_src = read("unbrowse-node/app/src/commands.rs")
asks_owner_src = strip_comments(extract_fn(commands_src, "pub fn asks_the_owner("))
check(
    "USDC an epoch" not in asks_owner_src,
    "commands.rs: asks_the_owner still says 'USDC an epoch' in OS approval prompts",
)
check(
    "a day" in asks_owner_src and "${}" in asks_owner_src,
    "commands.rs: OS approval prompts must use '$...' and 'a day'",
)
check(
    "daemon hub's Telegram bot" not in asks_owner_src,
    "commands.rs: asks_the_owner still contains internal 'daemon hub's Telegram bot' phrasing",
)

# 6. unb.rs
unb_src = strip_comments(read("unbrowse-node/app/src/bin/unb.rs"))
check(
    "(Money, Agents)" not in unb_src,
    "unb.rs: stale '(Money, Agents)' text still present",
)
check(
    "--help-all" in unb_src,
    "unb.rs: must support and mention '--help-all'",
)

if failures:
    print("SIMPLE_MODE_CORE_FAIL")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)

print("SIMPLE_MODE_CORE_OK")
