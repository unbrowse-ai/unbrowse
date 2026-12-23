#!/bin/sh
# Runs one test of agent-browser-core (lib) by its exact name and passes only when that test ran and passed.
set -u
name="${1:?name the test: module::path::test_name}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
cargo test --locked --manifest-path "$root/unbrowse-node/crates/browser/Cargo.toml" --lib -- --exact "$name" >"$log" 2>&1
code=$?
grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 15 "$log"
if ! grep -q "^test $name \.\.\. ok$" "$log"; then
  echo "BROWSER_TEST_FAIL: $name did not run and pass (cargo exit $code)"
  exit 1
fi
echo "BROWSER_TEST_OK: $name"
