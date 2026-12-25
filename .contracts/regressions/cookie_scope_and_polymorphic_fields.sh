#!/bin/sh
# Verifies general engine fixes for:
# 1. Omitting out-of-path and expired jar cookies on own-route dynamic paths instead of tripping the pre-send wire gate.
# 2. Marking default fields stale (`fields::records_gone`) when a polymorphic array switches element shape (`[null, ...]`).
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
    cargo test --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-learn --lib -- --exact "$name" >"$log" 2>&1
  code=$?
  grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 20 "$log"
  ok=0
  grep -q "^test $name \.\.\. ok$" "$log" && ok=1
  rm -f "$log"
  if [ "$ok" -ne 1 ]; then
    echo "GUARD_FAIL: unbrowse-learn $name (cargo exit $code)"
    exit 1
  fi
}
run_exact "client::client_state_tests::an_own_route_omits_path_scoped_and_expired_cookies_outside_scope_on_dynamic_path"
run_exact "fields::tests::defaults_for_polymorphic_list_items_are_gone_when_element_shape_changes"
echo "COOKIE_SCOPE_AND_POLYMORPHIC_FIELDS_OK tests=2"
