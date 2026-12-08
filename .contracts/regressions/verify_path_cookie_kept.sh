#!/bin/sh
# A session cookie set on a path below the page stays in the jar: the walk asks its browser for every cookie
# (cookies get --all), and the browser parses --all. Runs the two unit tests that pin it.
set -eu
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/work/unbrowse-core-pathcookie-target}
cd "$root/unbrowse-node"
[ -e vendor ] || ln -s "$HOME/unbrowse-work/vendor" vendor
cargo test -q -p unbrowse-learn --lib a_session_cookie_set_on_a_path_below_the_page_stays_the_sessions 2>&1 | tail -5
cd "$root/unbrowse-browser/cli"  # the same target folder: one build, not two
cargo test -q --bin agent-browser test_cookies_get_all_asks_for_every_cookie 2>&1 | tail -3
