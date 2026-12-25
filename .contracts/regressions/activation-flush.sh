#!/bin/sh
set -eu
cd unbrowse-node
cargo test --locked -p unbrowse-node-app --bin unbrowse-node first_call_after_start_reaches_the_worker_before_a_short_run_ends
