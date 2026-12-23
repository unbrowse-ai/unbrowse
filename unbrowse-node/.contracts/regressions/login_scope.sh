#!/bin/sh
set -eu
cargo build --locked -p unbrowse-node-app --bin unb --bin unbrowse-node
python3 .contracts/regressions/login_scope.py
