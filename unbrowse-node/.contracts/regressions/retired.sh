#!/bin/sh
set -eu
cargo build --locked -p unbrowse-node-app --bin unbrowse-node
python3 .contracts/regressions/retired.py
