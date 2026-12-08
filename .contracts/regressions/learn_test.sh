#!/bin/sh
# Runs one test of the learn crate (unbrowse-learn, its lib) by its exact name and passes only when that test ran and passed.
# A filter that matches no test passes `cargo test` with "running 0 tests"; so does a binary built from another
# checkout that shares CARGO_TARGET_DIR (its dep-info paths are relative, so cargo can take it as fresh). Either way the
# named test did not run, and that is a failure here, not a pass.
# Usage: .contracts/regressions/learn_test.sh <module::path::to::test_name>
set -u
name="${1:?name the test: module::path::test_name}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
main="$root"
if common="$(git -C "$root" rev-parse --git-common-dir 2>/dev/null)" && [ -n "$common" ]; then
  case "$common" in
    /*) ;;
    *) common="$root/$common" ;;
  esac
  main="$(cd "$(dirname "$common")" && pwd)"
fi
# vendor/ is gitignored, so a qualify worktree has no btls-sys and cargo dies before the test.
# The main checkout has it. A missing one is linked, and the test still has to run.
if [ ! -d "$root/unbrowse-node/vendor/btls-sys" ] && [ -d "$main/unbrowse-node/vendor/btls-sys" ]; then
  mkdir -p "$root/unbrowse-node/vendor"
  ln -s "$main/unbrowse-node/vendor/btls-sys" "$root/unbrowse-node/vendor/btls-sys"
fi
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
# One target for this crate, outside the release build's directory, so a qualify scratch
# rebuilds into the same place instead of filling the disk with a second copy.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$main/.contract-runs/learn-target}"
mkdir -p "$CARGO_TARGET_DIR"
# The target is shared so a qualify scratch does not fill the disk. Its dep-info paths are
# relative, so cargo can call another checkout's binary fresh. Drop this package when the
# checkout changes; the next test compiles the tree it is actually standing in.
stamp="$CARGO_TARGET_DIR/.learn-test-root"
here="$(cd "$root" && pwd -P)"
if [ ! -f "$stamp" ] || [ "$(cat "$stamp")" != "$here" ]; then
  cargo clean --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-learn >/dev/null
fi
printf '%s\n' "$here" >"$stamp"
cargo test --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-learn --lib -- --exact "$name" >"$log" 2>&1
code=$?
cp "$log" /tmp/door-press-last-learn.log
grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 15 "$log"
if ! grep -q "^test $name \.\.\. ok$" "$log"; then
  echo "LEARN_TEST_FAIL: $name did not run and pass (cargo exit $code)"
  exit 1
fi
echo "LEARN_TEST_OK: $name"
