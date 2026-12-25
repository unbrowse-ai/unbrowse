#!/bin/sh
# Builds this checkout's node (debug, into the main checkout's shared target, as the worktree build memory says) and
# drives it against live shop searches with node_speed_live.py --assert: every later value of a learned search answered
# by the one route, fast. Passes only on NODE_SPEED_LIVE_OK.
# Usage: .contracts/regressions/node_speed_live.sh [port]
set -u
root="$(cd "$(dirname "$0")/../.." && pwd)"
port="${1:-17931}"
main="$root"
if common="$(git -C "$root" rev-parse --git-common-dir 2>/dev/null)" && [ -n "$common" ]; then
  case "$common" in /*) ;; *) common="$root/$common" ;; esac
  main="$(cd "$(dirname "$common")" && pwd)"
fi
[ -d "$root/unbrowse-node/vendor" ] || ln -s "$main/unbrowse-node/vendor" "$root/unbrowse-node/vendor"
mkdir -p "$root/.contract-runs"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$main/unbrowse-node/target}" CARGO_INCREMENTAL=0
# The shared target can call another checkout's build fresh: the sources this work changes are touched first.
touch "$root"/unbrowse-node/app/src/*.rs "$root"/unbrowse-node/app/src/api/*.rs "$root"/unbrowse-node/crates/learn/src/*.rs
cargo build --locked --manifest-path "$root/unbrowse-node/Cargo.toml" -p unbrowse-node-app --bin unbrowse-node --color never >"$root/.contract-runs/node-speed-build.log" 2>&1 || {
  tail -20 "$root/.contract-runs/node-speed-build.log"; echo "NODE_SPEED_LIVE_FAIL: the node did not build"; exit 1; }
bin=/tmp/ubsp-bin/debug
mkdir -p "$bin"
cp "$CARGO_TARGET_DIR/debug/unbrowse-node" "$bin/unbrowse-node"
python3 -I "$root/.contracts/regressions/node_speed_live.py" --node "$bin/unbrowse-node" --dir /tmp/ubsp-live --port "$port" \
  --out "$root/.contract-runs/node-speed-live.json" --seed "${SEED_HOME:-$HOME/.unbrowse}" --assert
