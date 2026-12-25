#!/bin/sh
# Verifies credential.reference / decide.session-references:
# Held session values echoed in agent replies are emitted as per-value `vault:session:<site>:<handle>`
# references through the vault reference layer (never bare `{session}` and never raw bytes), reuse the
# same handle for identical live values, resolve via fill_inputs only toward their own site over HTTPS,
# and die when rotated or removed.
set -u
root="$(cd "$(dirname "$0")/../.." && pwd)"
main="$root"
if common="$(git -C "$root" rev-parse --git-common-dir 2>/dev/null)" && [ -n "$common" ]; then
  case "$common" in
    /*) ;;
    *) common="$root/$common" ;;
  esac
  main="$(cd "$(dirname "$common")" && pwd)"
fi
if [ ! -d "$root/unbrowse-node/vendor/btls-sys" ] && [ -d "$main/unbrowse-node/vendor/btls-sys" ]; then
  mkdir -p "$root/unbrowse-node/vendor"
  ln -s "$main/unbrowse-node/vendor/btls-sys" "$root/unbrowse-node/vendor/btls-sys"
fi
run_exact() {
  name="$1"
  log="$(mktemp)"
  CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
    cargo test --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-node-app --bin unbrowse-node -- --exact "$name" >"$log" 2>&1
  code=$?
  grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 20 "$log"
  ok=0
  grep -q "^test $name \.\.\. ok$" "$log" && ok=1
  rm -f "$log"
  if [ "$ok" -ne 1 ]; then
    echo "GUARD_FAIL: unbrowse-node $name (cargo exit $code)"
    exit 1
  fi
}
run_exact "api::tests::held_session_values_are_emitted_as_vault_references_and_die_with_their_value"
echo "SESSION_HELD_VAULT_REFS_OK tests=1"
