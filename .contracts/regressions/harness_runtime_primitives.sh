#!/bin/sh
# Runtime harness contract: route_json + unbrowse_inspect surface Field.description, 1-based DAG edges, door metadata,
# session-flow contract, and harness wiring hints, and unbrowse_judge(links=...) wires text/header/req_header/req_json/clock
# edges verified against the walk and live two-word HTTP replay.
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
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$main/.contract-runs/learn-target}"
mkdir -p "$CARGO_TARGET_DIR"
export CARGO_INCREMENTAL=0
exec "$(dirname "$0")/node_test.sh" api::tests::harness_inspect_and_wire_expose_runtime_dag_door_flow_and_edge_primitives
