#!/bin/sh
set -eu
cd "$(dirname "$0")/../test-banks/gate"
python3 -m unittest test_run_gate.Runner.test_codex_list_of_unbrowse_ui_metadata_does_not_supply_an_answer
