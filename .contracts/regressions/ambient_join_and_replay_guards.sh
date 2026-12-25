#!/bin/sh
# Verifies general engine fixes for ambient answer-join headers, deep subject-record lookup,
# equal-value path slot binding, document-over-subresource ranking, multi-schema alternate
# records when a witnessed path is absent, and path-input route reuse across entity goals.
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
  pkg="$1"
  target_flag="$2"
  name="$3"
  log="$(mktemp)"
  if [ "${UNBROWSE_CONTRACT_FAST_RELEASE:-0}" = "1" ]; then
    cargo test --release --locked --config 'profile.release.package.unbrowse-node-app.opt-level=0' \
      --manifest-path "$root/unbrowse-node/Cargo.toml" -p "$pkg" $target_flag -- --exact "$name" >"$log" 2>&1
  else
    cargo test --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p "$pkg" $target_flag -- --exact "$name" >"$log" 2>&1
  fi
  code=$?
  grep -E "^test |panicked|^  left|^ right|assertion|test result" "$log" || tail -n 20 "$log"
  ok=0
  grep -q "^test $name \.\.\. ok$" "$log" && ok=1
  rm -f "$log"
  if [ "$ok" -ne 1 ]; then
    echo "GUARD_FAIL: $pkg $name (cargo exit $code)"
    exit 1
  fi
}
run_exact unbrowse-learn "--lib" "answer::tests::browser_transport_headers_are_not_sent_record_ids"
run_exact unbrowse-learn "--lib" "graph::held_tests::ambient_browser_headers_and_duplicate_gets_do_not_join_spine"
run_exact unbrowse-learn "--lib" "goal::tests::thing_holding_reaches_subject_record_past_sixteen_earlier_mentions"
run_exact unbrowse-learn "--lib" "lab::synth::tests::equal_value_path_inputs_bind_by_path_position_in_body_by_example"
run_exact unbrowse-node-app "--bin unbrowse-node" "learn::own_ask_tests::a_side_call_missing_the_asked_metric_cannot_beat_its_document"
run_exact unbrowse-node-app "--bin unbrowse-node" "learn::own_ask_tests::a_redirect_to_equal_path_segments_keeps_two_distinct_inputs"
run_exact unbrowse-node-app "--bin unbrowse-node" "api::tests::a_multi_schema_page_route_returns_records_when_recorded_path_is_absent"
run_exact unbrowse-node-app "--bin unbrowse-node" "api::tests::said_with_another_value_reuses_a_path_input_route_for_a_new_entity"
echo "AMBIENT_JOIN_AND_REPLAY_GUARDS_OK tests=8"
