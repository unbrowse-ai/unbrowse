#!/bin/sh
set -eu
cd "$(dirname "$0")/../test-banks/gate"
python3 -m unittest test_run_gate.Runner.test_codex_usage_limit_stops_the_bank_after_one_client
