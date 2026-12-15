#!/usr/bin/env python3
"""Run a Rust test binary's ignored tests across N isolated parallel OS processes, with optional retry-once.

Used by coverage.yml for unbrowse-browser/cli's ~187 Chrome e2e tests, which mutate process-wide env vars
(`EnvGuard`) and previously ran serially (`--test-threads=1`, ~13 min). Running them across N separate OS
processes with isolated `TMPDIR` per worker keeps env vars and Chrome temp profiles completely separate while
inheriting `LLVM_PROFILE_FILE` (`%p` per PID) so `cargo llvm-cov report` merges every worker's coverage.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import os
import pathlib
import re
import subprocess
import sys
import tempfile

FAILED_RE = re.compile(r"^test (\S+) \.\.\. FAILED$", re.M)
REPORTED_RE = re.compile(r"^test (\S+) \.\.\. ", re.M)


def load_skips(skip_file: pathlib.Path | None, extra: list[str]) -> set[str]:
    skips = set(extra)
    if skip_file and skip_file.is_file():
        for raw in skip_file.read_text(encoding="utf-8").splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            skips.add(line.split("\t", 1)[0].strip())
    return skips


def discover_tests(binary: str, skips: set[str], cwd: str | None = None) -> list[str]:
    proc = subprocess.run(
        [binary, "--ignored", "--list"],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=True,
    )
    tests: list[str] = []
    for line in proc.stdout.splitlines():
        if line.endswith(": test"):
            name = line[:-6].strip()
            if name and name not in skips:
                tests.append(name)
    return tests


def shard_round_robin(items: list[str], jobs: int) -> list[list[str]]:
    n = max(1, min(jobs, len(items)))
    buckets: list[list[str]] = [[] for _ in range(n)]
    for idx, item in enumerate(items):
        buckets[idx % n].append(item)
    return [b for b in buckets if b]


def parse_failures(output: str) -> list[str]:
    seen: list[str] = []
    for m in FAILED_RE.finditer(output):
        name = m.group(1)
        if name not in seen:
            seen.append(name)
    return seen


def unreported(tests: list[str], output: str) -> list[str]:
    """The tests with no result line in output: an abort mid-shard took them with it, so they never ran."""
    reported = set(REPORTED_RE.findall(output))
    return [name for name in tests if name not in reported]


def run_batch(
    binary: str,
    tests: list[str],
    *,
    cwd: str | None = None,
    isolate_tmp: bool = True,
) -> tuple[int, str]:
    env = dict(os.environ)
    tmp_ctx = tempfile.TemporaryDirectory(prefix="rust-shard-") if isolate_tmp else None
    try:
        if tmp_ctx is not None:
            env["TMPDIR"] = tmp_ctx.name
        cmd = [binary, "--ignored", "--exact", "--test-threads=1", "--nocapture", *tests]
        proc = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        return proc.returncode, proc.stdout
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


def run_sharded(
    binary: str,
    tests: list[str],
    *,
    jobs: int = 4,
    retry_once: bool = False,
    cwd: str | None = None,
    log_path: pathlib.Path | None = None,
) -> tuple[int, list[str], list[str]]:
    """Run `tests` across `jobs` parallel workers. Returns (exit_code, initial_failures, final_failures)."""
    if not tests:
        return 0, [], []
    shards = shard_round_robin(tests, jobs)
    chunks: list[str] = []
    initial_failed: list[str] = []
    rc = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(shards)) as pool:
        futs = [pool.submit(run_batch, binary, shard, cwd=cwd) for shard in shards]
        for idx, fut in enumerate(futs):
            code, out = fut.result()
            chunks.append(f"=== shard {idx + 1}/{len(shards)} (exit {code}, {len(shards[idx])} tests) ===\n{out}\n")
            # A test with no result line never ran (an abort took the rest of its shard with it): it is
            # failed for the retry, never counted passed, even beside a test the shard did name FAILED.
            missing = unreported(shards[idx], out)
            if code != 0 or missing:
                rc = 1
                for name in parse_failures(out) + missing:
                    if name not in initial_failed:
                        initial_failed.append(name)

    final_failed = list(initial_failed)
    if rc != 0 and retry_once and initial_failed:
        print(f"retrying {len(initial_failed)} failed test(s) once serially: {', '.join(initial_failed)}", flush=True)
        retry_code, retry_out = run_batch(binary, initial_failed, cwd=cwd)
        chunks.append(f"=== retry-once ({len(initial_failed)} tests, exit {retry_code}) ===\n{retry_out}\n")
        missing = unreported(initial_failed, retry_out)
        if retry_code == 0 and not missing:
            rc = 0
            final_failed = []
        else:
            parsed = parse_failures(retry_out) + missing
            final_failed = parsed if parsed else initial_failed

    combined = "".join(chunks)
    if log_path is not None:
        log_path.parent.mkdir(parents=True, exist_ok=True)
        with log_path.open("a", encoding="utf-8") as fh:
            fh.write(combined)
    else:
        sys.stdout.write(combined)

    passed = len(tests) - len(final_failed)
    verdict = "ok" if rc == 0 else "FAILED"
    summary = f"test result: {verdict}. {passed} passed; {len(final_failed)} failed; 0 ignored; 0 measured; 0 filtered out\n"
    if log_path is not None:
        with log_path.open("a", encoding="utf-8") as fh:
            fh.write(summary)
    print(summary.strip(), flush=True)
    return rc, initial_failed, final_failed


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--binary", required=True, help="Path to compiled Rust test binary")
    ap.add_argument("--skip-file", type=pathlib.Path, help="TSV of test names to skip (# comments ignored)")
    ap.add_argument("--skip", action="append", default=[], help="Extra exact test name to skip")
    ap.add_argument("--jobs", type=int, default=4, help="Parallel worker processes (default: 4)")
    ap.add_argument("--retry-once", action="store_true", help="Retry failed test names once serially")
    ap.add_argument("--log", type=pathlib.Path, help="Append full output to this log file")
    ap.add_argument("--cwd", help="Working directory for the test binary")
    args = ap.parse_args(argv)

    skips = load_skips(args.skip_file, args.skip)
    tests = discover_tests(args.binary, skips, cwd=args.cwd)
    print(f"discovered {len(tests)} ignored test(s) (skipped {len(skips)} listed); running across {min(args.jobs, max(1, len(tests)))} worker(s)", flush=True)
    rc, initial_failed, final_failed = run_sharded(
        args.binary,
        tests,
        jobs=args.jobs,
        retry_once=args.retry_once,
        cwd=args.cwd,
        log_path=args.log,
    )
    if initial_failed and not final_failed:
        print(f"::warning::flaky test(s) passed on retry-once: {', '.join(initial_failed)}", flush=True)
    elif final_failed:
        for name in final_failed:
            print(f"::error::test failed: {name}", flush=True)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())
