#!/bin/sh
set -eu
cd "$(dirname "$0")/../unbrowse-browser/cli"
export AGENT_BROWSER_ARGS='--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1'
export RUST_MIN_STACK=16777216
log=$(mktemp)
trap 'rm -f "$log"' EXIT
case_name=native::e2e_tests::e2e_save_state_cross_domain
if ! cargo test --locked --bin agent-browser "$case_name" -- --exact --ignored >"$log" 2>&1; then
    tail -40 "$log"
    exit 1
fi
grep -F "test $case_name ... ok" "$log"
