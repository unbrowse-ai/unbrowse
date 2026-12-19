#!/bin/sh
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT/unbrowse-node"

run_one() {
  out="$(cargo test --locked "$@" -- --exact 2>&1)"
  echo "$out"
  echo "$out" | grep -q "1 passed" || {
    echo "FAIL: expected 1 passed for: $*" >&2
    exit 1
  }
}

# 1. Detector regex must be cached (OnceLock), not compiled per call in named::pairs
run_one -p unbrowse-detector named::tests::pairs_reuses_compiled_regex

# 2. Walks must enforce a byte budget in addition to WALKS_KEPT
run_one -p unbrowse-node-app --bin unbrowse-node learn::tests::walks_evict_past_byte_budget

# 3. READ_ROUTES must prune deleted route files
run_one -p unbrowse-node-app --bin unbrowse-node store::node_lock_tests::read_routes_prunes_deleted_files

# 4. macOS/Linux give_back_memory must execute cleanly and release heap pressure
run_one -p unbrowse-node-app --bin unbrowse-node store::node_lock_tests::give_back_memory_runs_cleanly
