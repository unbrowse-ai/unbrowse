#!/bin/sh
# Runs verify_google_signin_no_window_e2e.py against a scratch node built from this checkout, with windows allowed
# (ALLOW_HEADED=1), as an owner's node runs. Needs GSI_EMAIL (an address Google knows; no password is typed) and a
# built node and browser program (cargo build -p unbrowse-node-app; unbrowse-browser/cli debug build).
# NODE overrides the node binary: run it with a build from before the change to see the test fail.
set -eu
root=$(git rev-parse --show-toplevel)
cd "$root"
[ -n "${GSI_EMAIL:-}" ] || { echo "blocked: GSI_EMAIL is unset"; exit 2; }
target=${CARGO_TARGET_DIR:-$root/../unbrowse-core-gsi-target}
NODE=${NODE:-$target/debug/unbrowse-node}
BP=$(ls -d "$root"/unbrowse-browser/cli/target/debug/* | grep -E '/agent-[a-z]+$' | head -1)
PORT=${PORT:-17851}
dir=/tmp/uge  # short: the browser's socket path holds it
[ -f "$dir/node.pid" ] && kill "$(cat "$dir/node.pid")" 2>/dev/null || true
rm -rf "$dir"; mkdir -p "$dir"
ALLOW_HEADED=1 NODE="$NODE" BROWSER_PROGRAM="$BP" PORT="$PORT" SIGNING_PROGRAM="${SIGNING_PROGRAM:-$HOME/.nvm/versions/node/v26.13.1/bin/node}" \
  sh test-banks/popular-sites/scratch-node.sh "$dir" >/dev/null 2>&1
trap 'kill "$(cat "$dir/node.pid")" 2>/dev/null || true' EXIT
for _ in $(seq 1 30); do curl -sf -m 2 "http://127.0.0.1:$PORT/v1/health" >/dev/null && break; sleep 2; done
python3 -I .contracts/regressions/verify_google_signin_no_window_e2e.py "$dir" "$PORT"
