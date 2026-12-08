#!/usr/bin/env python3
"""Standing regression check for two-way Boat <-> Steam Machine runner routing and failover."""
from __future__ import annotations

import pathlib
import re
import shutil
import subprocess
import sys

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github" / "workflows"
SHIP_WORKFLOWS = {"release.yml", "updates.yml", "installers-device-test.yml", "promote-rc.yml"}
ROUTED_LINUX = re.compile(
    r"^\$\{\{ fromJSON\(\(github\.repository == 'unbrowse-ai/unbrowse-core' && vars\.CI_LINUX_(SMALL|MEDIUM|LARGE)\) \|\| '\"(boat-small|boat|boat-large)\"'\) \}\}$"
)


def run(cmd: list[str], label: str) -> None:
    proc = subprocess.run(cmd, cwd=ROOT, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if proc.returncode != 0:
        sys.stderr.write(f"[FAIL] {label}\n{proc.stdout}\n")
        raise SystemExit(1)
    print(f"[PASS] {label}")


def check_workflows() -> None:
    routed_count = 0
    bad = []
    for path in sorted(WORKFLOWS.glob("*.yml")):
        doc = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
        jobs = doc.get("jobs") or {}
        for jname, job in jobs.items():
            runs_on = job.get("runs-on")
            r = str(runs_on or "")
            if path.name in SHIP_WORKFLOWS:
                if "CI_LINUX_" in r or "self-hosted" in r or "steam-machine" in r:
                    bad.append(f"{path.name}:{jname} ships to users and must not use pool/CI_LINUX_* ({r})")
                continue
            if r in ("boat-small", "boat", "boat-large"):
                bad.append(f"{path.name}:{jname} still hardcodes {r} instead of ROUTED_LINUX")
            elif ROUTED_LINUX.match(r):
                routed_count += 1
    if bad:
        raise SystemExit("WORKFLOW_ROUTING_FAIL:\n  " + "\n  ".join(bad))
    if routed_count < 40:
        raise SystemExit(f"WORKFLOW_ROUTING_FAIL: expected >=40 routed Linux jobs, found {routed_count}")
    print(f"[PASS] workflow_routing ({routed_count} routed Linux jobs; ship workflows isolated)")


def find_quint() -> str | None:
    found = shutil.which("quint")
    if found:
        return found
    nvm = pathlib.Path.home() / ".nvm" / "versions" / "node"
    if nvm.is_dir():
        for candidate in sorted(nvm.glob("*/bin/quint"), reverse=True):
            if candidate.is_file():
                return str(candidate)
    return None


def check_quint() -> None:
    spec = ROOT / "spec" / "app" / "runner_failover.qnt"
    if not spec.is_file():
        raise SystemExit(f"QUINT_SPEC_MISSING: {spec}")
    quint = find_quint()
    if quint:
        env_path = str(pathlib.Path(quint).parent) + ":" + str(subprocess.os.environ.get("PATH", ""))
        for cmd, label in (
            ([quint, "typecheck", str(spec)], "quint typecheck runner_failover.qnt"),
            (
                [quint, "run", "--invariant=safety", "--max-steps=15", "--max-samples=5000", str(spec)],
                "quint run runner_failover.qnt",
            ),
        ):
            env = dict(subprocess.os.environ, PATH=env_path)
            proc = subprocess.run(cmd, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if proc.returncode != 0:
                sys.stderr.write(f"[FAIL] {label}\n{proc.stdout}\n")
                raise SystemExit(1)
            print(f"[PASS] {label}")
    else:
        print("[SKIP] quint binary not on PATH; spec presence verified")


def main() -> int:
    failover_script = ROOT / ".github" / "scripts" / "runner_failover.py"
    failover_test = ROOT / ".github" / "scripts" / "test" / "test_runner_failover.py"
    for p in (failover_script, failover_test):
        if not p.is_file():
            raise SystemExit(f"MISSING_FILE: {p.relative_to(ROOT)}")

    check_quint()
    check_workflows()
    run([sys.executable, "-I", str(failover_test)], "test_runner_failover.py")
    run([sys.executable, "-I", str(ROOT / ".github/scripts/test/test_place_jobs.py")], "test_place_jobs.py")
    run([sys.executable, str(ROOT / ".github/scripts/test/test_workflow_security.py")], "test_workflow_security.py")
    run([sys.executable, str(ROOT / ".github/scripts/test/test_ci_on_our_machines.py")], "test_ci_on_our_machines.py")
    run([sys.executable, str(ROOT / ".github/scripts/test/test_ci_vm_efficiency.py")], "test_ci_vm_efficiency.py")
    run([sys.executable, "-I", str(ROOT / ".github/scripts/public_tree.py"), "check"], "public_tree.py check")
    print("CI_RUNNER_FAILOVER_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
