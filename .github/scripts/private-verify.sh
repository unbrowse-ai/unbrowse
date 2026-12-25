#!/usr/bin/env bash
cd "$(dirname "$0")/../.." || exit 1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
python3 unbrowse-sdk/codegen/generate.py --check
for suite in promotion_gate behaviour_coverage coverage_counts_every_node_test ci_scope sdk_polish workflow_security pinned_actions; do
  test -s ".github/scripts/test/test_$suite.py"
  python3 -m unittest discover -s .github/scripts/test -p "test_$suite.py"
done
