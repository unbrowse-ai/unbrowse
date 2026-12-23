#!/bin/sh
set -eu
if [ -z "${QA_PROFILE:-}" ]; then
  cargo build --locked -p unbrowse-node-app --bin unbrowse-node --bin unb
fi
python3 .contracts/regressions/retired.py
python3 .contracts/regressions/retired_mcp.py
