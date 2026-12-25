#!/bin/sh
set -eu
cd unbrowse-node
log=$(mktemp)
trap 'rm "$log"' EXIT
if ! cargo test --locked -p unbrowse-learn --lib page::tests:: -- --test-threads=1 >"$log" 2>&1; then
  tail -32 "$log"
  exit 1
fi
grep -Fx 'test page::tests::a_page_that_says_most_of_a_sentence_answers_it ... ok' "$log"
grep -Fx 'test page::tests::a_short_page_that_says_the_ask_answers_over_a_state_that_never_does ... ok' "$log"
echo PAGE_ANSWER_OK
