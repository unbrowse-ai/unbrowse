#!/usr/bin/env python3
"""Local macOS CI runner for unbrowse-core (runs every CI job without GitHub Actions).

Usage:
  python3 -I scripts/local-ci/run.py --all                    # full pre-release CI suite
  python3 -I scripts/local-ci/run.py --scope origin/staging   # only jobs touched since base ref
  python3 -I scripts/local-ci/run.py --job secret,short,window
  python3 -I scripts/local-ci/run.py --list
  python3 -I scripts/local-ci/run.py --dry-run --all
  python3 -I scripts/local-ci/run.py --verify-receipt <sha>
"""

import argparse
import json
import os
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_RECEIPT_DIR = Path.home() / ".local" / "share" / "unbrowse-local-ci" / "receipts"


@dataclass
class Step:
    name: str
    cmd: List[str]
    cwd: str = "."
    shell: bool = False
    env: Optional[Dict[str, str]] = None


def build_env() -> Dict[str, str]:
    """Build an environment that finds local Mac toolchains without hardcoding usernames."""
    env = dict(os.environ)
    home = Path.home()
    candidates = [
        home / "tools" / "zig-aarch64-macos-0.17.0",
        home / ".local" / "zig",
        home / ".local" / "opt" / "zig-aarch64-macos-0.17.0",
        home / ".local" / "opt" / "nasm" / "bin",
        home / ".local" / "opt" / "makensis" / "bin",
        home / ".local" / "bin",
        home / ".cargo" / "bin",
        Path("/opt/homebrew/bin"),
        Path("/usr/local/bin"),
    ]
    existing = env.get("PATH", "").split(os.pathsep)
    prefix = [str(p) for p in candidates if p.is_dir() and str(p) not in existing]
    env["PATH"] = os.pathsep.join(prefix + existing)
    nsis_share = home / ".local" / "opt" / "makensis" / "share" / "nsis"
    if nsis_share.is_dir() and "NSISDIR" not in env:
        env["NSISDIR"] = str(nsis_share)
    # Keep Rust debug builds compact on a local Mac (matches ci.yml's lint job).
    env.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
    return env


def ensure_modern_python_bin(base_env: Dict[str, str]) -> str:
    """Prefer a local-ci venv with Python 3.11+ and PyYAML, and expose it as `python3` on PATH."""
    path = base_env.get("PATH", "")
    venv_py = Path.home() / ".local" / "share" / "unbrowse-local-ci" / "venv" / "bin" / "python3"
    chosen: Optional[str] = None
    if venv_py.is_file():
        chosen = str(venv_py)
    else:
        for name in ("python3.13", "python3.12", "python3.11"):
            found = shutil.which(name, path=path)
            if found:
                chosen = found
                break
    if chosen:
        shim_dir = Path(tempfile.gettempdir()) / "unbrowse-local-ci-pybin"
        shim_dir.mkdir(parents=True, exist_ok=True)
        link = shim_dir / "python3"
        if not link.exists() or (link.is_symlink() and os.readlink(link) != chosen):
            if link.exists() or link.is_symlink():
                link.unlink()
            link.symlink_to(chosen)
        base_env["PATH"] = f"{shim_dir}{os.pathsep}{path}"
        return chosen
    return sys.executable


def job_steps(include_browser: bool = False, py: Optional[str] = None) -> Dict[str, List[Step]]:
    """Map of every CI job from .github/workflows/ci.yml to its local Mac steps."""
    py = py or sys.executable
    jobs: Dict[str, List[Step]] = {
        "secret": [
            Step("secret_scan.py", [py, "-I", ".github/scripts/secret_scan.py"]),
            Step("CLAUDE.md == AGENTS.md", ["cmp", "CLAUDE.md", "AGENTS.md"]),
        ],
        "scripts": [
            Step("updates.mjs tests", ["node", "--test", ".github/scripts/test/*.test.mjs"], shell=True),
            Step("check_signing_jobs.py", [py, ".github/scripts/test/check_signing_jobs.py"]),
            Step("workflow script tests", [py, "-m", "unittest", "discover", "-s", ".github/scripts/test", "-p", "test_*.py", "-v"]),
            Step("attack bank tests", [py, "-I", "-m", "unittest", "discover", "-s", "test-banks/attack", "-p", "test_*.py"]),
            Step("popular-sites tests", [py, "-m", "unittest", "discover", "-s", "test-banks/popular-sites", "-p", "test_*_sites.py"]),
            Step("gate bank harness tests", [py, "-m", "unittest", "discover", "-s", "test-banks/gate", "-p", "test_*.py"]),
            Step(
                "promotion gate refuses 17 Nov baseline",
                [
                    "sh",
                    "-c",
                    'f=test-banks/gate/fixtures/staging-2026-11-17; out=$(mktemp); '
                    'trap "rm -f $out" EXIT; '
                    'status=0; python3 -I .github/scripts/promotion_gate.py check '
                    '--coverage "$f/coverage-summary.json" --bank-results "$f/results.jsonl" --md "$out" || status=$?; '
                    '[ "$status" = 1 ] || { echo "gate did not refuse 17 Nov baseline (exit $status)"; exit 1; }',
                ],
            ),
            Step("local-ci own tests", [py, "-I", "-m", "unittest", "discover", "-s", "scripts/local-ci", "-p", "test_*.py", "-v"]),
        ],
        "short": [
            Step("integrations/check.py", [py, "-I", "integrations/check.py"]),
            Step(
                "Codex installer tests",
                [py, "-I", "-m", "unittest", "discover", "-s", "integrations/codex", "-p", "test_*.py", "-v"],
            ),
            Step("Hermes plugin tests", [py, "-m", "unittest", "discover", "-s", "tests", "-v"], cwd="integrations/hermes"),
            Step("Route x-ray tests", [py, "-I", "-m", "unittest", "discover", "-s", "scripts/xray", "-p", "test_*.py", "-v"]),
            Step("Verify skill CLI tests", [py, "-I", "-m", "unittest", "discover", "-s", "skills/verify-unbrowse/scripts", "-p", "test_*.py", "-v"]),
            Step("Source rules tests", [py, "-I", "-m", "unittest", "discover", "-s", "scripts/rules", "-p", "test_*.py", "-v"]),
            Step(
                "Browser dashboard upstream check",
                [
                    "sh",
                    "-c",
                    'if grep -rn "Unbrowse fork" . ; then echo "A fork line in the dashboard"; exit 1; fi; '
                    'version=$(node -p "require(\'./package.json\').version"); '
                    'fork=$(grep -o "\\*\\*v[0-9][0-9.]*\\*\\*" ../../FORK.md | head -1 | tr -d "*v"); '
                    '[ -n "$fork" ] && [ "$version" = "$fork" ] || { echo "dashboard $version != FORK.md v$fork"; exit 1; }',
                ],
                cwd="unbrowse-browser/packages/dashboard",
            ),
            Step("Telemetry worker tests", ["node", "--test", "test/*.test.mjs"], cwd="unbrowse-telemetry", shell=True),
            Step("RPC gateway tests", ["sh", "-c", "[ -d node_modules ] || npm ci; npm test"], cwd="unbrowse-rpc"),
        ],
        "sdk-ts": [
            Step("TypeScript SDK", ["sh", "-c", "[ -d node_modules ] || npm ci --ignore-scripts; npm test"], cwd="unbrowse-sdk/typescript"),
            Step("OpenClaw plugin", ["sh", "-c", "[ -d node_modules ] || npm ci --ignore-scripts; npm test"], cwd="integrations/openclaw"),
            Step("ElizaOS plugin", ["sh", "-c", "[ -d node_modules ] || npm ci --ignore-scripts; npm test"], cwd="integrations/elizaos"),
        ],
        "sdk-py": [
            Step("Python SDK unit tests", [py, "-m", "unittest", "discover", "-s", "tests", "-v"], cwd="unbrowse-sdk/python"),
            Step("SDK codegen matches agent-api.json", [py, "unbrowse-sdk/codegen/generate.py", "--check"]),
        ],
        "window": [
            Step("Patch Zig std", [py, "-I", ".github/scripts/patch_zig_std.py"]),
            Step("zig build test", ["zig", "build", "test"], cwd="unbrowse-node/window"),
            Step("zig build", ["zig", "build"], cwd="unbrowse-node/window"),
        ],
        "lint": [
            Step("Apply TLS patch", ["sh", "scripts/apply-tls-patch.sh"], cwd="unbrowse-node"),
            Step("cargo clippy", ["cargo", "clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"], cwd="unbrowse-node"),
        ],
        "node": [
            Step("Apply TLS patch", ["sh", "scripts/apply-tls-patch.sh"], cwd="unbrowse-node"),
            Step("Build debug agent-browser", ["cargo", "build", "--locked"], cwd="unbrowse-browser/cli"),
            Step("cargo test --workspace", ["cargo", "test", "--workspace", "--locked"], cwd="unbrowse-node"),
            Step("connect-e2e.sh", ["sh", "scripts/connect-e2e.sh", "target/debug/unbrowse-node", "target/debug/unb"], cwd="unbrowse-node"),
            Step("install-e2e.sh", ["sh", "scripts/install-e2e.sh", "target/debug/unbrowse-node", "target/debug/unb"], cwd="unbrowse-node"),
            Step(
                "legacy-mcp-e2e.sh",
                [
                    "sh",
                    "-c",
                    "(cd ../unbrowse-sdk/typescript && ([ -d node_modules ] || npm ci --ignore-scripts) && npm run build) && "
                    "sh scripts/legacy-mcp-e2e.sh target/debug/unbrowse-node target/debug/unb ../unbrowse-sdk/typescript/dist/cli.js",
                ],
                cwd="unbrowse-node",
            ),
        ],
        "engine": [
            Step("Browser engine unit tests", ["cargo", "test", "--locked"], cwd="unbrowse-node/crates/browser"),
            Step(
                "Browser CLI unit tests",
                ["cargo", "test", "--locked"],
                cwd="unbrowse-browser/cli",
                env={"RUST_MIN_STACK": "16777216"},
            ),
        ],
    }
    if include_browser:
        jobs["engine"].append(
            Step(
                "Browser engine real-Chrome walks",
                ["cargo", "test", "--locked", "--", "--ignored", "--test-threads=1", "--skip", "windows_process"],
                cwd="unbrowse-node/crates/browser",
            )
        )
        jobs["node"].append(
            Step(
                "Live view real-browser test",
                [
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "unbrowse-node-app",
                    "--bin",
                    "unbrowse-node",
                    "--",
                    "--ignored",
                    "--test-threads=1",
                    "the_live_view_follows_the_page_to_another_site",
                ],
                cwd="unbrowse-node",
            )
        )
    return jobs


SCOPE_MAP = {
    "scripts": "scripts",
    "short": "short",
    "sdk_ts": "sdk-ts",
    "sdk_py": "sdk-py",
    "window": "window",
    "node": "node",
    "engine": "engine",
}


def resolve_scoped_jobs(base_ref: str, all_jobs: List[str]) -> List[str]:
    diff = subprocess.run(
        ["git", "diff", "--name-only", f"{base_ref}...HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if diff.returncode != 0:
        return all_jobs
    changed = diff.stdout
    scope = subprocess.run(
        [
            sys.executable,
            "-I",
            ".github/scripts/ci-scope.py",
            "--event",
            "pull_request",
            "--complete",
            "true",
            "--jobs",
            "engine",
            "node",
            "window",
            "scripts",
            "short",
            "sdk_ts",
            "sdk_py",
        ],
        cwd=ROOT,
        input=changed,
        capture_output=True,
        text=True,
    )
    if scope.returncode != 0:
        return all_jobs
    selected = ["secret"]
    for line in scope.stdout.splitlines():
        if "=" not in line:
            continue
        k, v = line.strip().split("=", 1)
        if v == "true" and k in SCOPE_MAP:
            j = SCOPE_MAP[k]
            if j not in selected:
                selected.append(j)
            if j == "node" and "lint" not in selected:
                selected.append("lint")
    return selected


def head_sha() -> str:
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()


def tree_dirty() -> bool:
    out = subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, text=True).strip()
    return bool(out)


def verify_receipt(sha: str, receipt_dir: Path) -> int:
    path = receipt_dir / f"{sha}.json"
    if not path.is_file():
        print(f"LOCAL_CI_RECEIPT_MISSING {sha} (expected {path})", file=sys.stderr)
        return 1
    try:
        data = json.loads(path.read_text())
    except Exception as exc:
        print(f"LOCAL_CI_RECEIPT_CORRUPT {path}: {exc}", file=sys.stderr)
        return 1
    if data.get("sha") != sha or not data.get("ok") or not data.get("all_jobs"):
        print(f"LOCAL_CI_RECEIPT_INVALID {sha}: ok={data.get('ok')} all_jobs={data.get('all_jobs')}", file=sys.stderr)
        return 1
    print(f"LOCAL_CI_RECEIPT_OK {sha} ({path})")
    return 0


def run_step(step: Step, base_env: Dict[str, str], dry_run: bool) -> Tuple[bool, float]:
    cwd = ROOT / step.cwd
    env = dict(base_env)
    if step.env:
        env.update(step.env)
    cmd_str = " ".join(step.cmd) if not step.shell else " ".join(step.cmd)
    if dry_run:
        print(f"  DRY_RUN [{step.cwd}] {step.name}: {cmd_str}")
        return True, 0.0
    t0 = time.monotonic()
    print(f"  -> {step.name} ({step.cwd})", flush=True)
    if step.shell:
        proc = subprocess.run(" ".join(step.cmd), cwd=cwd, env=env, shell=True)
    else:
        proc = subprocess.run(step.cmd, cwd=cwd, env=env)
    dt = time.monotonic() - t0
    ok = proc.returncode == 0
    print(f"  {'PASS' if ok else 'FAIL'} {step.name} ({dt:.1f}s)", flush=True)
    return ok, dt


def raise_nofile_limit() -> None:
    """macOS defaults soft RLIMIT_NOFILE to 256, which trips parallel Rust socket tests."""
    try:
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        target = 16384 if hard == resource.RLIM_INFINITY else min(16384, hard)
        if soft < target:
            resource.setrlimit(resource.RLIMIT_NOFILE, (target, hard))
    except (OSError, ValueError):
        pass


def main() -> int:
    raise_nofile_limit()
    ap = argparse.ArgumentParser(description="Run unbrowse-core CI locally on macOS without GitHub Actions.")
    ap.add_argument("--list", action="store_true", help="List available CI jobs and exit.")
    ap.add_argument("--all", action="store_true", help="Run every CI job (required for release cut receipt).")
    ap.add_argument("--scope", metavar="BASE_REF", help="Only run jobs reached by git diff BASE_REF...HEAD.")
    ap.add_argument("--job", help="Comma-separated list of jobs to run.")
    ap.add_argument("--browser", action="store_true", help="Also run real-Chrome ignored tests in engine and node.")
    ap.add_argument("--dry-run", action="store_true", help="Print steps without executing them.")
    ap.add_argument("--keep-going", action="store_true", help="Continue running remaining jobs after a failure.")
    ap.add_argument("--verify-receipt", metavar="SHA", help="Verify a passing full-suite receipt exists for SHA.")
    ap.add_argument("--receipt-dir", default=str(DEFAULT_RECEIPT_DIR), help="Directory for CI receipts.")
    args = ap.parse_args()

    receipt_dir = Path(args.receipt_dir)
    if args.verify_receipt:
        return verify_receipt(args.verify_receipt, receipt_dir)

    base_env = build_env()
    all_map = job_steps(include_browser=args.browser, py=ensure_modern_python_bin(base_env))
    all_names = list(all_map.keys())
    if args.list:
        for name, steps in all_map.items():
            print(f"{name:12s} ({len(steps)} steps)")
        return 0

    if args.job:
        selected = [j.strip() for j in args.job.split(",") if j.strip()]
        unknown = [j for j in selected if j not in all_map]
        if unknown:
            print(f"unknown jobs: {', '.join(unknown)} (known: {', '.join(all_names)})", file=sys.stderr)
            return 2
    elif args.scope:
        selected = resolve_scoped_jobs(args.scope, all_names)
    elif args.all:
        selected = all_names
    else:
        selected = resolve_scoped_jobs("origin/staging", all_names)

    sha = head_sha()
    dirty = tree_dirty()
    results: Dict[str, dict] = {}
    overall_ok = True
    t_start = time.monotonic()

    print(f"=== local-ci ({sha[:9]}{' DIRTY' if dirty else ''}) jobs: {', '.join(selected)} ===", flush=True)
    for job in selected:
        print(f"\n[{job}]", flush=True)
        job_ok = True
        step_records = []
        for step in all_map[job]:
            ok, dt = run_step(step, base_env, args.dry_run)
            step_records.append({"name": step.name, "ok": ok, "seconds": round(dt, 2)})
            if not ok:
                job_ok = False
                overall_ok = False
                if not args.keep_going:
                    break
        results[job] = {"ok": job_ok, "steps": step_records}
        if not job_ok and not args.keep_going:
            break

    total_s = time.monotonic() - t_start
    print("\n=== local-ci summary ===")
    for job, rec in results.items():
        status = "PASS" if rec["ok"] else "FAIL"
        print(f"  {status:4s} {job}")
    print(f"Total: {total_s:.1f}s")

    is_full = set(all_names).issubset(set(results.keys()))
    if not args.dry_run:
        receipt_dir.mkdir(parents=True, exist_ok=True)
        receipt = {
            "sha": sha,
            "dirty": dirty,
            "ok": overall_ok and not dirty,
            "all_jobs": is_full,
            "timestamp_utc": datetime.now(timezone.utc).isoformat(),
            "seconds": round(total_s, 2),
            "jobs": results,
        }
        # Only stamp a clean tree's SHA receipt so dirty edits can't spoof a release gate.
        out_path = receipt_dir / (f"{sha}.json" if not dirty else f"{sha}.dirty.json")
        out_path.write_text(json.dumps(receipt, indent=2) + "\n")
        print(f"Receipt: {out_path}")

    if overall_ok:
        print(f"LOCAL_CI_OK {sha}")
        return 0
    print(f"LOCAL_CI_FAIL {sha}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
