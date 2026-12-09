#!/usr/bin/env bash
# Standing regression check for PR A: pure-CLI hands commands, stuck viewer lock fixes,
# headless dialog bypass, setup --yolo wiring, proxy accept backoff, and CDP URL cache fallback.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

# 1. Exact source invariants (Zig UI + Rust CLI + SDK CLI parity)
python3 - <<'PY'
import pathlib, re, sys

def read(rel):
    return pathlib.Path(rel).read_text(encoding="utf-8")

main_rs = read("unbrowse-node/app/src/main.rs")
cli_rs = read("unbrowse-node/app/tests/cli_node.rs")
ts_cli = read("unbrowse-sdk/typescript/src/cli.ts")
py_cli = read("unbrowse-sdk/python/src/unbrowse/cli.py")
hands_screen = read("unbrowse-node/window/src/screens/hands.zig")
hands_zig = read("unbrowse-node/window/src/hands.zig")
shell_zig = read("unbrowse-node/window/src/shell.zig")
proxy_rs = read("unbrowse-node/crates/learn/src/proxy.rs")
hands_rs = read("unbrowse-node/app/src/hands.rs")

# CLI word parity between NODE_COMMAND_WORDS (main.rs) and COMMAND_WORDS (cli_node.rs)
m_main = re.search(r"const NODE_COMMAND_WORDS:\s*\[&str;\s*(\d+)\]\s*=\s*\[(.*?)\];", main_rs, re.S)
m_cli = re.search(r"const COMMAND_WORDS:\s*\[&str;\s*(\d+)\]\s*=\s*\[(.*?)\];", cli_rs, re.S)
assert m_main and m_cli, "missing NODE_COMMAND_WORDS or COMMAND_WORDS"
w_main = re.findall(r'"([^"]+)"', m_main.group(2))
w_cli = re.findall(r'"([^"]+)"', m_cli.group(2))
assert w_main == w_cli, f"CLI command list mismatch: {set(w_main) ^ set(w_cli)}"
assert "hands" in w_main, "missing 'hands' CLI subcommand in NODE_COMMAND_WORDS"
assert '"hands"' in ts_cli, "missing 'hands' in TS SDK NODE_COMMANDS"
assert '"hands"' in py_cli, "missing 'hands' in Python SDK NODE_COMMANDS"

# Passive frame fetch must NOT reset HELD timer forever
frame_fn = re.search(r"pub fn frame\(walk: &str\).*?\n\}", hands_rs, re.S)
assert frame_fn, "missing hands::frame"
assert "touch_held(" not in frame_fn.group(0), "hands::frame still calls touch_held(), causing infinite lock on animated pages"

# Proxy accept loop must back off on error instead of zero-sleep busy-spin
assert "let Ok((client, _)) = accepted else { continue };" not in proxy_rs, "proxy.rs still has zero-sleep busy-spin on accept() error"

# Zig Browser screen header URL must clip/truncate so Give back is never pushed off-screen
page_words = re.search(r"fn page\b.*?(const words = .*?;)", hands_screen, re.S)
assert page_words and ".clip()" in page_words.group(1), "screens/hands.zig header URL container missing .clip()"
assert "look.clipTo(" in hands_screen, "screens/hands.zig must bound unwrapped URL text width via look.clipTo so nanoui cannot push Give back off-screen"
assert "hands_give_back" in hands_zig and ".fetch(.hands)" in hands_zig, "window/src/hands.zig must refetch .hands after give-back in case SSE dropped"
hands_branch = re.search(r"if \(a\.screen == \.activity or a\.screen == \.hands\).*?hands_screen\.view", shell_zig, re.S)
assert hands_branch and ".scrollY()" not in hands_branch.group(0), "shell.zig .hands outer sheet must NOT use .scrollY() or nanoui steals picture wheel events"
hands_view = re.search(r"pub fn view\(.*?^}", hands_screen, re.S | re.M)
assert hands_view and ".scrollY()" in hands_view.group(0), "screens/hands.zig must keep sibling ask container scrollable via .scrollY() outside page()"

print(f"PURE_CLI_SOURCE_OK words={len(w_main)}")
PY

# 2. Targeted fast Rust unit tests (PR A scope only — never workspace-wide on host)
out="$(cargo test --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node -- --exact \
  hands::tests::passive_frame_does_not_keep_a_quiet_hold_alive \
  hands::tests::owner_reach_counts_an_active_remote_responder \
  owner_dialog::tests::headless_mode_refuses_gui_dialog \
  browse::order_tests::tab_idle_respects_env_and_bounds \
  browse::order_tests::cached_cdp_url_falls_back_only_on_transient_busy \
  setup::tests::setup_owner_yes_honors_yolo_mode \
  tests::parse_hands_cli_builds_valid_owner_calls 2>&1)"
printf '%s\n' "$out"
printf '%s\n' "$out" | grep -q "test result: ok\. 7 passed; 0 failed;"

echo "PURE_CLI_HANDOFF_OK"
