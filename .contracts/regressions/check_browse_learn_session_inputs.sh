#!/usr/bin/env bash
# Standing source regression check for browse learn wait bound, read-only write/beacon
# pre-filter, browse capture log compaction & asset body dedup, browse session cookie
# seeding/preservation, uncorrupted unbrowse_logins refs & IANA timezone masking, and
# quoted/slugified route input binding + caller-phrase sparing.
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

run_node_test() {
  if [[ -n "${UNBROWSE_NODE_TARGET_DIR:-}" ]]; then
    CARGO_TARGET_DIR="$UNBROWSE_NODE_TARGET_DIR" cargo test "$@"
  else
    cargo test "$@"
  fi
}

run_browser_test() {
  if [[ -n "${UNBROWSE_BROWSER_TARGET_DIR:-}" ]]; then
    CARGO_TARGET_DIR="$UNBROWSE_BROWSER_TARGET_DIR" cargo test "$@"
  else
    cargo test "$@"
  fi
}

run_and_expect() {
  local kind="$1" expected="$2"
  shift 2
  local out rc=0
  if [[ "$kind" == "node" ]]; then
    out="$(run_node_test "$@" 2>&1)" || rc=$?
  else
    out="$(run_browser_test "$@" 2>&1)" || rc=$?
  fi
  printf '%s\n' "$out"
  if [[ "$rc" -ne 0 ]]; then
    exit "$rc"
  fi
  printf '%s\n' "$out" | grep -q "test result: ok\. ${expected} passed; 0 failed;"
}

run_and_expect node 10 --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node -- --exact \
  learn::tests::leaving_learn_wait_is_bounded_when_another_learn_hangs \
  learn::tests::read_only_goal_skips_third_party_empty_post_beacon_and_write_route_build \
  learn::tests::compact_browse_log_trims_dead_prefix_and_preserves_sockets_and_tail \
  learn::tests::kept_session_preserves_recorded_cookie_expiry \
  learn::tests::refresh_jar_merges_without_dropping_when_site_unseeded \
  api::browse::observe_tests::fresh_session_open_skips_leaving_learn \
  api::tests::unbrowse_logins_preserves_vault_refs_when_account_matches_held_cookie \
  api::tests::bind_inputs_accepts_quoted_and_slugified_spaced_input_names \
  api::tests::said_to_an_agent_spares_walked_phrase_inside_callers_input \
  session_held::tests::iana_timezone_cookie_is_left_in_answers

run_and_expect browser 2 --manifest-path unbrowse-node/crates/browser/Cargo.toml --lib -- --exact \
  session::tests::seed_params_includes_expires_when_present \
  capture::tests::follow_a_rewrite_reports_when_log_was_replaced

run_and_expect browser 1 --manifest-path unbrowse-browser/cli/Cargo.toml --bin agent-browser -- --exact \
  native::unbrowse::capture::tests::asset_body_skips_stylesheets_images_and_dedups_recent_scripts

python3 -I .github/scripts/secret_scan.py
echo "BROWSE_LEARN_SESSION_INPUTS_SOURCE_OK"
