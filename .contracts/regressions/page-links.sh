#!/bin/sh
set -eu
cd unbrowse-node
log=$(mktemp)
trap 'rm "$log"' EXIT
if ! cargo test --locked -p unbrowse-learn --lib page::tests::links_ -- --test-threads=1 >"$log" 2>&1; then
  tail -60 "$log"
  exit 1
fi
for test in links_stop_at_the_budget_and_keep_main_first links_do_not_copy_the_whole_page; do
  grep -Fx "test page::tests::$test ... ok" "$log"
done
echo PAGE_LINKS_OK
