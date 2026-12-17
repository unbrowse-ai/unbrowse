#!/usr/bin/env python3
"""Behavioral witness for fast, reliable CI (P0+P1+P2+P3, Option A)."""
from __future__ import annotations

import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def run(cmd: list[str], cwd: pathlib.Path = ROOT) -> None:
    print(f"$ {' '.join(cmd)}", flush=True)
    proc = subprocess.run(cmd, cwd=str(cwd))
    if proc.returncode != 0:
        sys.exit(proc.returncode)


def main() -> int:
    # 1. Verify scripts exist and their dedicated unit tests pass
    for script in (
        ".github/scripts/sharded_rust_tests.py",
        ".github/scripts/test/test_sharded_rust_tests.py",
        ".github/scripts/test/test_ci_artifact.py",
        ".github/scripts/test/test_ci_fast_reliable.py",
    ):
        p = ROOT / script
        if not p.is_file():
            print(f"MISSING required file: {script}", file=sys.stderr)
            return 1

    # 2. Run targeted workflow/script unit tests (security, wiring, scope, place_jobs, artifact, sharded tests, efficiency, revert, promotion, fast-reliable)
    for test_file in (
        ".github/scripts/test/test_ci_fast_reliable.py",
        ".github/scripts/test/test_ci_scope.py",
        ".github/scripts/test/test_place_jobs.py",
        ".github/scripts/test/test_ci_artifact.py",
        ".github/scripts/test/test_sharded_rust_tests.py",
        ".github/scripts/test/test_ci_vm_efficiency.py",
        ".github/scripts/test/test_workflow_security.py",
        ".github/scripts/test/test_workflow_wiring.py",
        ".github/scripts/test/test_ci_on_our_machines.py",
        ".github/scripts/test/test_coverage_counts_every_node_test.py",
        ".github/scripts/test/test_revert_ci_skip.py",
        ".github/scripts/test/test_promotion_gate.py",
        ".github/scripts/test/test_agent_user_step.py",
        "scripts/rules/test_release_gates.py",
    ):
        run([sys.executable, test_file])

    # 3. Verify check 7 fix in unbrowse-node/app/src/hands.rs (missing binary refuses immediately even with INVOCATION_ID)
    run([
        "cargo", "test", "--locked", "-p", "unbrowse-node-app", "--bin", "unbrowse-node",
        "hands::tests::open_window_missing_binary_refuses_immediately",
        "--", "--exact",
    ], cwd=ROOT / "unbrowse-node")
    run([
        "cargo", "test", "--locked", "-p", "unbrowse-node-app", "--bin", "unbrowse-node",
        "hands::tests::reach_owner_stops_immediately_when_opened_window_exits_early",
        "--", "--exact",
    ], cwd=ROOT / "unbrowse-node")

    print("CI_FAST_RELIABLE_BEHAVIORAL_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
