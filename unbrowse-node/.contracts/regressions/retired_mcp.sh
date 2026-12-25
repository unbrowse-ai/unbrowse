#!/bin/sh
set -eu
cargo build --locked -p unbrowse-node-app --bin unbrowse-node --bin unb
python3 .contracts/regressions/retired_mcp.py
