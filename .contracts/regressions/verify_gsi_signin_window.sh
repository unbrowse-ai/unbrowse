#!/bin/sh
# A site's "Sign in with Google" window reaches the agent session that clicked it (unbrowse-browser):
# the browser starts with FedCM off, in the one --disable-blink-features switch Chrome reads, and a window that a
# cross-site frame opened (Google's button) is followed through that frame to the page that holds it, and so to the
# session whose tab that page is. Seen on eatigo.com, 4 December 2026: with FedCM on, the window had no opener and
# the node answered "The click changed nothing".
set -eu
cd "$(git rev-parse --show-toplevel)/unbrowse-browser/cli"
if ! out=$(RUST_MIN_STACK=16777216 CARGO_INCREMENTAL=0 cargo test --locked --bin agent-browser --color never -- \
  a_window_a_cross_site_frame_opened_is_its_pages_sessions \
  test_build_args_turn_fedcm_off_in_the_one_blink_switch \
  unbrowse::launch::tests 2>&1); then
  echo "$out" | grep -E "^test |panicked|assertion|left:|right:|error(\[|:)|test result" | head -40
  exit 1
fi
echo "$out" | grep -E "^test |test result"
ran=$(echo "$out" | awk '/^test .* \.\.\. ok$/ { n++ } END { print n + 0 }')
[ "$ran" -ge 4 ] || { echo "only $ran of the 4 tests ran"; exit 1; }
echo "gsi-signin-window: $ran tests ok"
