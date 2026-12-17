#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

python3 .github/scripts/test/test_checks_green.py
python3 .github/scripts/test/test_workflow_security.py
python3 .github/scripts/test/test_release_order.py
python3 .github/scripts/test/test_promotion_gate.py
python3 .github/qa/test_passed_on_pr.py

echo "NOV27_CI_RELEASE_OK: all workflow, release-gate, passed-on-pr, and security tests passed"
