#!/usr/bin/env bash
# Standing regression check for PR B: multi-profile & default-browser cookie auto-sync,
# vault case-insensitive / unambiguous eTLD+1 / alias lookup, opt-in sealed --auto-sync,
# --auto-login, and --auto-register <email> flags, and unbrowse_walk sign-in retry parity.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

python3 - <<'PY'
import pathlib, re

main_rs = pathlib.Path("unbrowse-node/app/src/main.rs").read_text(encoding="utf-8")
cli_rs = pathlib.Path("unbrowse-node/app/tests/cli_node.rs").read_text(encoding="utf-8")
ts_cli = pathlib.Path("unbrowse-sdk/typescript/src/cli.ts").read_text(encoding="utf-8")
py_cli = pathlib.Path("unbrowse-sdk/python/src/unbrowse/cli.py").read_text(encoding="utf-8")
m_main = re.search(r"const NODE_COMMAND_WORDS:\s*\[&str;\s*(\d+)\]\s*=\s*\[(.*?)\];", main_rs, re.S)
m_cli = re.search(r"const COMMAND_WORDS:\s*\[&str;\s*(\d+)\]\s*=\s*\[(.*?)\];", cli_rs, re.S)
assert m_main and m_cli
w_main = re.findall(r'"([^"]+)"', m_main.group(2))
w_cli = re.findall(r'"([^"]+)"', m_cli.group(2))
assert w_main == w_cli, f"CLI command list mismatch: {set(w_main) ^ set(w_cli)}"
for word in ("auto-sync", "auto-login", "auto-register"):
    assert word in w_main, f"missing '{word}' in NODE_COMMAND_WORDS"
    assert f'"{word}"' in ts_cli, f"missing '{word}' in TS SDK NODE_COMMANDS"
    assert f'"{word}"' in py_cli, f"missing '{word}' in Python SDK NODE_COMMANDS"

print(f"AUTO_SYNC_AUTH_SOURCE_OK words={len(w_main)}")
PY

out="$(cargo test --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node -- --exact \
  browsers::tests::recognises_extra_chromium_families_and_channels \
  browsers::tests::parses_default_https_browser_bundle_id \
  import::other::tests::discovers_default_webkit_browser_cookie_store \
  import::tests::profile_subdirs_finds_default_and_numbered_profiles \
  import::tests::chosen_prefers_httponly_session_over_stale_tracking_cookie \
  vault::tests::resolve_login_normalises_case_alias_and_unambiguous_site \
  owner_dialog::tests::autonomous_flags_default_off_and_seal_with_root_key \
  api::browse::observe_tests::auto_auth_hint_never_guesses_across_multiple_logins \
  tests::yolo_start_words_accepts_flag_only_for_node_start \
  commands::tests::yolo_owner_command_partition_keeps_cards_and_wallet_hard_guarded \
  api::tests::the_agent_api_manifest_is_current 2>&1)"
printf '%s\n' "$out"
printf '%s\n' "$out" | grep -q "test result: ok\. 11 passed; 0 failed;"

python3 unbrowse-sdk/codegen/generate.py --check
echo "AUTO_SYNC_AUTH_OK"
