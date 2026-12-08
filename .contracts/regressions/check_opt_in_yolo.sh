#!/usr/bin/env bash
# Standing regression gate verifying opt-in --yolo mode in unbrowse-node:
# - Default OFF; activated only by daemon launch flag (--yolo) or root-key-sealed owner.yolo
# - Routine approvals (session imports, agent grants, passkeys, vault, routine settings) auto-approve and log to activity
# - Card checkout approvals, wallet exports/sends/restores/links, coin/chain/bounty spends, and persisting yolo ON remain hard-guarded
# - --yolo is rejected on shell subcommands (no privilege escalation)
# - agent-api.json and generated TS/Python SDKs stay in sync
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

grep -q "pub struct YoloStatus" unbrowse-node/app/src/owner_dialog.rs || { echo "FAIL: missing YoloStatus"; exit 1; }
grep -q "YOLO_SEAL" unbrowse-node/app/src/owner_dialog.rs || { echo "FAIL: missing YOLO_SEAL"; exit 1; }
grep -q "pub fn yolo_allows_command" unbrowse-node/app/src/commands.rs || { echo "FAIL: missing yolo_allows_command"; exit 1; }
grep -q '"yolo"' unbrowse-node/app/src/commands.rs || { echo "FAIL: missing yolo owner command"; exit 1; }
grep -q '"--yolo"' unbrowse-node/app/src/main.rs || { echo "FAIL: missing --yolo start flag"; exit 1; }

cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node yolo_
python3 unbrowse-sdk/codegen/generate.py --check

echo "OPT_IN_YOLO_OK"
