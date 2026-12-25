#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"

cargo test --locked --manifest-path "$ROOT/unbrowse-node/crates/browser/Cargo.toml" --lib \
  cdp::launched::every_system_tests::command_line_names_profile_handles_apostrophe_paths_and_windows_verbatim_prefix

cargo test --locked --manifest-path "$ROOT/unbrowse-node/Cargo.toml" \
  -p unbrowse-node-app --bin unbrowse-node -- --exact \
  browse::tests::relaunch_in_a_window_preserves_recorded_host_profile \
  browse::tests::official_twin_site_login_holds_frame_check_to_the_validated_pages_site \
  api::browse::observe_tests::refused_no_window_gates_relaunch_and_skips_background_learn

echo "NOV27_BROWSER_VAULT_OK: all 4 regression tests passed"
