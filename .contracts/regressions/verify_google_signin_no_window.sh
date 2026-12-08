#!/bin/sh
# Google's sign-in refuses a browser with no window ("This browser or app may not be secure", a 200 page at
# /signin/rejected), and accepts the same address in the same browser with one (eatigo.com, 4 December 2026, twice
# each way). The node reads that page from the browsing log, from where its last read stopped, and launches the site's
# browser again with a window, so the sign-in goes on with no one asked.
set -eu
cd "$(git rev-parse --show-toplevel)/unbrowse-node"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$(git rev-parse --show-toplevel)/../unbrowse-core-gsi-target}"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
if ! out=$(cargo test --locked -p unbrowse-node-app --bin unbrowse-node --color never -- \
  browse::tests::a_sign_in_that_refuses_a_browser_with_no_window_is_read_from_the_log \
  browse::tests::a_client_a_door_refused_with_no_window_is_opened_once_in_one \
  browse::tests::the_browsers_switches_ride_in_one_args_value 2>&1); then
  echo "$out" | grep -E "^test |panicked|assertion|left:|right:|error(\[|:)|test result" | head -40
  exit 1
fi
echo "$out" | grep -E "^test |test result"
ran=$(echo "$out" | awk '/^test .* \.\.\. ok$/ { n++ } END { print n + 0 }')
[ "$ran" -ge 3 ] || { echo "only $ran of the 3 tests ran"; exit 1; }
echo "google-signin-no-window: $ran tests ok"
