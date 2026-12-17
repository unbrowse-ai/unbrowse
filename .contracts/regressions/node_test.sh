#!/bin/sh
# Runs one test of the node's binary by its exact name and passes only when that test ran and passed.
# A filter that matches no test passes `cargo test` with "running 0 tests"; so does a binary built from another
# checkout that shares CARGO_TARGET_DIR (its dep-info paths are relative, so cargo can take it as fresh). Either way the
# named test did not run, and that is a failure here, not a pass.
# Usage: .contracts/regressions/node_test.sh <module::path::to::test_name>
set -u
name="${1:?name the test: module::path::test_name}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
cargo test --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-node-app --bin unbrowse-node -- --exact "$name" >"$log" 2>&1
code=$?
grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 15 "$log"
if ! grep -q "^test $name \.\.\. ok$" "$log"; then
  echo "NODE_TEST_FAIL: $name did not run and pass (cargo exit $code)"
  exit 1
fi
echo "NODE_TEST_OK: $name"
