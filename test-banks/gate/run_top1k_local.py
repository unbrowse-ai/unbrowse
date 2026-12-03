#!/usr/bin/env python3
"""Run the UNB-307 top-1,000 site benchmark locally with bounded parallel scratch nodes.

Mirrors `.github/workflows/gate-bank.yml` (scope `top1k`) without GitHub Actions:
  - builds the debug node, `unb`, and `agent-browser` once (if missing or `--build`),
  - groups sites into batches of `--per` (default 12), running up to `--workers` (default 4)
    fresh scratch nodes side by side, each on its own free port pair (never 7787/7788),
  - runs each batch's cold asks sequentially then warm twins in parallel via `run_gate.py run`
    (with `NodeWatch` RSS cap, 429 exponential backoff, and credential-refusal fail-fast),
  - stops each batch's node, devnet, and browser processes and deletes its scratch dir right
    after collecting its results so disk usage stays flat,
  - runs the single rerun pass (`run_gate.py again`) on fresh nodes for any task that measured
    nothing (`infra`/`error`) or changed from `promoted-1k.json`,
  - writes `results.jsonl`, `meta.json`, and `score.md` (and `verdict.md`/`rereads.json` with
    `--check-gate`) in the exact shape `promotion_gate.py check --top1k-only` and `record-1k`
    expect.

Resumes from `<out-dir>/results.jsonl`; touch `<out-dir>/STOP` to drain active batches and exit.
"""
from __future__ import annotations

import argparse
import concurrent.futures as cf
import glob
import json
import os
import platform
import re
import resource
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import run_gate  # noqa: E402

TOP1K_BANK = REPO_ROOT / "test-banks" / "popular-sites" / "top-1000.json"
DEFAULT_FLOOR = HERE / "promoted-1k.json"
DEFAULT_SCRATCH = REPO_ROOT / "test-banks" / "popular-sites" / "scratch-node.sh"
PROMOTION_GATE = REPO_ROOT / ".github" / "scripts" / "promotion_gate.py"

# Same permission-model probe scratch-node.sh runs to verify Node 25+ can sandbox a page's code.
NODE_SANDBOX_PROBE = (
    'if(!process.permission||process.permission.has("child")||'
    'process.getBuiltinModule("node:sqlite"))process.exit(1);'
    'var denied=function(e){process.exit(e&&e.code==="ERR_ACCESS_DENIED"?0:1)};'
    'try{require("net").connect(9,"127.0.0.1").on("error",denied)'
    '.on("connect",function(){process.exit(1)})}catch(e){denied(e)}'
)


def git_output(*args: str, cwd: Path = REPO_ROOT) -> str:
    try:
        out = subprocess.run(
            ["git", *args], cwd=cwd, capture_output=True, text=True, check=True, timeout=15
        )
        return out.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def default_runner_name() -> str:
    sys_name = platform.system().lower()
    if sys_name == "darwin":
        sys_name = "macos"
    arch = platform.machine().lower() or "unknown"
    return f"local-{sys_name}-{arch}"


def _version_key(path: str) -> tuple[int, ...]:
    nums = [int(x) for x in re.findall(r"\d+", path)]
    return tuple(nums) if nums else (0,)


def _node_can_sandbox(node_bin: str) -> bool:
    if not node_bin or not os.access(node_bin, os.X_OK):
        return False
    try:
        res = subprocess.run(
            [node_bin, "--permission", "--no-experimental-sqlite", "-e", NODE_SANDBOX_PROBE],
            capture_output=True,
            timeout=10,
        )
        return res.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def find_signing_program(explicit: str | None = None, env: dict[str, str] | None = None) -> str:
    """Locate a Node 25+ binary whose permission model blocks child processes and network."""
    env = os.environ if env is None else env
    candidates: list[str] = []
    if explicit:
        candidates.append(explicit)
    if env.get("SIGNING_PROGRAM"):
        candidates.append(env["SIGNING_PROGRAM"])
    which_node = shutil.which("node", path=env.get("PATH"))
    if which_node:
        candidates.append(which_node)
    home = Path(env.get("HOME") or os.path.expanduser("~"))
    for pattern in (
        str(home / ".nvm" / "versions" / "node" / "v*" / "bin" / "node"),
        str(home / ".fnm" / "node-versions" / "v*" / "installation" / "bin" / "node"),
        str(home / ".volta" / "tools" / "image" / "node" / "*" / "bin" / "node"),
    ):
        matches = sorted(glob.glob(pattern), key=_version_key, reverse=True)
        candidates.extend(matches)
    candidates.extend(["/opt/homebrew/bin/node", "/usr/local/bin/node"])

    seen: set[str] = set()
    for cand in candidates:
        real = os.path.abspath(cand)
        if real in seen:
            continue
        seen.add(real)
        if _node_can_sandbox(real):
            return real
    raise SystemExit(
        "run_top1k_local: no Node 25+ runtime found for scratch-node.sh "
        "(install Node 25+ or pass --signing-program / SIGNING_PROGRAM)"
    )


def _port_in_use(port: int) -> bool:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(0.2)
    try:
        if s.connect_ex(("127.0.0.1", port)) == 0:
            return True
    finally:
        s.close()
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        probe.bind(("127.0.0.1", port))
        return False
    except OSError:
        return True
    finally:
        probe.close()


class PortPool:
    """Thread-safe allocator of free (node, devnet) port pairs, always clear of 7787/7788."""

    def __init__(self, base: int = 18200, span: int = 2000):
        self.base = base
        self.span = span
        self._cursor = base
        self._held: set[int] = set()
        self._lock = threading.Lock()

    def acquire(self) -> int:
        with self._lock:
            checked = 0
            p = self._cursor
            while checked < self.span:
                if p < 1024 or p > 65533:
                    p = 1024
                if (
                    p not in (7787, 7788)
                    and (p + 1) not in (7787, 7788)
                    and p not in self._held
                    and (p + 1) not in self._held
                    and not _port_in_use(p)
                    and not _port_in_use(p + 1)
                ):
                    self._held.add(p)
                    self._held.add(p + 1)
                    self._cursor = p + 2
                    if self._cursor >= self.base + self.span:
                        self._cursor = self.base
                    return p
                p += 2
                if p >= self.base + self.span:
                    p = self.base
                checked += 2
        raise RuntimeError(f"no free port pair in [{self.base}, {self.base + self.span})")

    def release(self, port: int) -> None:
        with self._lock:
            self._held.discard(port)
            self._held.discard(port + 1)


def pending_sites(tasks: list[dict], results_path: Path) -> list[str]:
    """Cold task IDs (one per site, in bank order) that still need a pass-1 run.

    A site is pending if either its cold task or warm twin has no result yet, or its
    latest recorded outcome is `infra`.
    """
    done = run_gate.load_results(str(results_path)) if results_path.exists() else {}
    by_site: dict[str, list[str]] = {}
    order: list[str] = []
    for t in tasks:
        site_id = t.get("after") or t["id"]
        if site_id not in by_site:
            by_site[site_id] = []
            order.append(site_id)
        by_site[site_id].append(t["id"])
    todo: list[str] = []
    for site_id in order:
        if any(
            tid not in done or done[tid].get("outcome") == "infra"
            for tid in by_site[site_id]
        ):
            todo.append(site_id)
    return todo


def site_batches(site_ids: list[str], tasks: list[dict], per: int) -> list[list[str]]:
    """Group site IDs into batches of `per`, expanding each site to its cold + warm task IDs."""
    by_site: dict[str, list[str]] = {}
    for t in tasks:
        site_id = t.get("after") or t["id"]
        by_site.setdefault(site_id, []).append(t["id"])
    batches: list[list[str]] = []
    for i in range(0, len(site_ids), per):
        chunk = site_ids[i : i + per]
        ids: list[str] = []
        for s in chunk:
            ids.extend(by_site.get(s, [s]))
        if ids:
            batches.append(ids)
    return batches


def free_disk_gb(path: Path) -> float:
    usage = shutil.disk_usage(str(path))
    return usage.free / (1024**3)


def _kill_pid(pid: int) -> None:
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        return
    deadline = time.time() + 2.0
    while time.time() < deadline:
        try:
            os.kill(pid, 0)
        except OSError:
            return
        time.sleep(0.1)
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass


def default_scratch_root() -> str:
    if os.name == "posix" and os.path.isdir("/tmp"):
        return "/tmp"
    return tempfile.gettempdir()


def stop_scratch_processes(scratch_dir: Path, port: int) -> None:
    """Stop the scratch node, its devnet anvil (port+1), and any Chrome using this scratch dir."""
    pid_file = scratch_dir / "node.pid"
    if pid_file.exists():
        raw = pid_file.read_text(errors="replace").strip()
        if raw.isdigit():
            _kill_pid(int(raw))
    # Match the unique scratch dir (covers anvil state/bin, Chrome user-data-dir, and mcp.json)
    # plus anvil's port flag without GNU-only \b (BSD/macOS pkill treats \b literally).
    for pattern in (str(scratch_dir), f"anvil.*--port {port + 1} "):
        try:
            subprocess.run(["pkill", "-f", pattern], capture_output=True, timeout=5)
        except (OSError, subprocess.SubprocessError):
            pass


def ensure_binaries(
    repo_root: Path,
    node_bin: Path,
    unb_bin: Path,
    browser_bin: Path,
    *,
    force_build: bool = False,
    no_build: bool = False,
) -> None:
    missing = [p for p in (node_bin, unb_bin, browser_bin) if not (p.exists() and os.access(p, os.X_OK))]
    if not force_build and not missing:
        return
    if no_build:
        names = ", ".join(str(p) for p in missing)
        raise SystemExit(f"run_top1k_local: missing debug binary ({names}) and --no-build was set")
    vendor = repo_root / "unbrowse-node" / "vendor"
    if not vendor.exists():
        subprocess.run(
            ["sh", "scripts/apply-tls-patch.sh"],
            cwd=repo_root / "unbrowse-node",
            check=True,
        )
    subprocess.run(
        ["cargo", "build", "--locked", "--manifest-path", str(repo_root / "unbrowse-browser" / "cli" / "Cargo.toml")],
        cwd=repo_root,
        check=True,
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--manifest-path",
            str(repo_root / "unbrowse-node" / "Cargo.toml"),
            "--bin",
            "unbrowse-node",
            "--bin",
            "unb",
        ],
        cwd=repo_root,
        check=True,
    )


def _format_counts(rows: list[dict]) -> str:
    counts: dict[str, int] = {}
    for r in rows:
        out = r.get("outcome", "error")
        counts[out] = counts.get(out, 0) + 1
    order = ("right", "set_aside", "confidently_wrong", "honest_fail", "unfinished", "warm_browsed", "error", "infra")
    parts = [f"{k}={counts[k]}" for k in order if counts.get(k)]
    return " ".join(parts) or "none"


def write_meta(
    out_dir: Path,
    *,
    runner: str,
    tree: str,
    commit: str,
    run_id: str,
    sites: int | None,
    model: str,
    judge_model: str,
    claude: str,
    per: int,
    workers: int,
) -> Path:
    meta_path = out_dir / "meta.json"
    meta = {
        "runner": runner,
        "tree": tree or None,
        "commit": commit or None,
        "node_ref": None,
        "run": run_id,
        "shards": 1,
        "ran": [0],
        "sites": sites,
        "model": model,
        "judge_model": judge_model,
        "claude": claude,
        "per": per,
        "workers": workers,
    }
    meta_path.write_text(json.dumps(meta, indent=1) + "\n")
    return meta_path


class LocalBenchDriver:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.repo_root = Path(args.repo_root).resolve()
        self.bank = Path(args.bank).resolve()
        self.scratch_script = Path(args.scratch_script).resolve()
        self.scratch_root = Path(args.scratch_root).resolve()
        self.out_dir = Path(args.out_dir).resolve()
        self.out_dir.mkdir(parents=True, exist_ok=True)
        self.results_path = self.out_dir / "results.jsonl"
        self.results_path.touch(exist_ok=True)
        self.log_path = self.out_dir / "driver.log"
        self.stop_file = self.out_dir / "STOP"

        cargo_target = os.environ.get("CARGO_TARGET_DIR")
        self.node_bin = Path(
            args.node
            or (Path(cargo_target) / "debug" / "unbrowse-node" if cargo_target else self.repo_root / "unbrowse-node" / "target" / "debug" / "unbrowse-node")
        ).resolve()
        self.unb_bin = Path(
            args.unb
            or (Path(cargo_target) / "debug" / "unb" if cargo_target else self.repo_root / "unbrowse-node" / "target" / "debug" / "unb")
        ).resolve()
        self.browser_bin = Path(
            args.browser
            or (Path(cargo_target) / "debug" / "agent-browser" if cargo_target else self.repo_root / "unbrowse-browser" / "cli" / "target" / "debug" / "agent-browser")
        ).resolve()

        self.signing_program = find_signing_program(args.signing_program)
        self.ports = PortPool(base=args.port_base)
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.stop_reason: str | None = None
        self.active_scratches: dict[Path, int] = {}
        self.active_procs: set[subprocess.Popen] = set()
        self.batch_seq = 0
        self.started_at = time.time()
        self.commit = git_output("rev-parse", "HEAD", cwd=self.repo_root)
        self.short_sha = git_output("rev-parse", "--short", "HEAD", cwd=self.repo_root) or "local"
        self.tree = git_output("rev-parse", "HEAD^{tree}", cwd=self.repo_root)
        self.run_id = f"local-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}"

    def log(self, msg: str) -> None:
        stamp = time.strftime("%Y-%m-%d %H:%M:%S")
        line = f"[{stamp}] {msg}"
        with self.lock:
            print(line, flush=True)
            with open(self.log_path, "a") as f:
                f.write(line + "\n")

    def _should_stop(self) -> str | None:
        if self.stop_event.is_set():
            return self.stop_reason or "stopped"
        if self.stop_file.exists():
            return "STOP file present"
        if free_disk_gb(self.scratch_root) < self.args.min_free_gb:
            return f"free disk below {self.args.min_free_gb:.1f} GB"
        return None

    def _start_scratch(self, scratch_dir: Path, batch_label: str) -> tuple[int, Path]:
        last_err = ""
        for _ in range(16):
            port = self.ports.acquire()
            shutil.rmtree(scratch_dir, ignore_errors=True)
            home_dir = scratch_dir / "home"
            home_dir.mkdir(parents=True, exist_ok=True)
            foundry = Path.home() / ".foundry"
            if foundry.exists():
                link = home_dir / ".foundry"
                if not link.exists():
                    try:
                        link.symlink_to(foundry)
                    except OSError:
                        pass
            env = dict(os.environ)
            env.update(
                NODE=str(self.node_bin),
                BROWSER_PROGRAM=str(self.browser_bin),
                PORT=str(port),
                SIGNING_PROGRAM=self.signing_program,
            )
            res = subprocess.run(
                ["sh", str(self.scratch_script), str(scratch_dir)],
                cwd=self.repo_root,
                env=env,
                capture_output=True,
                text=True,
                timeout=180,
                start_new_session=True,
            )
            if res.returncode == 0:
                token_path = scratch_dir / "token"
                token = token_path.read_text().strip()
                token_path.unlink(missing_ok=True)
                mcp_path = scratch_dir / "mcp.json"
                mcp = {
                    "mcpServers": {
                        "unbrowse": {
                            "command": str(self.unb_bin),
                            "args": ["mcp"],
                            "env": {
                                "UNBROWSE_NODE": f"http://127.0.0.1:{port}",
                                "UNBROWSE_AGENT_TOKEN": token,
                            },
                        }
                    }
                }
                mcp_path.write_text(json.dumps(mcp))
                os.chmod(mcp_path, 0o600)
                with self.lock:
                    self.active_scratches[scratch_dir] = port
                return port, mcp_path
            combined = (res.stdout or "") + "\n" + (res.stderr or "")
            stop_scratch_processes(scratch_dir, port)
            self.ports.release(port)
            if "already answers" in combined:
                continue
            last_err = combined.strip()[-800:]
            raise RuntimeError(f"{batch_label}: scratch-node.sh failed on port {port}: {last_err}")
        raise RuntimeError(f"{batch_label}: could not claim a free scratch port ({last_err})")

    def _run_batch(self, phase: str, idx: int, total_batches: int, task_ids: list[str]) -> int:
        why = self._should_stop()
        if why:
            return 0
        with self.lock:
            self.batch_seq += 1
            seq = self.batch_seq
        scratch_dir = self.scratch_root / f"u1k-{os.getpid()}-{seq}"
        batch_label = f"{phase} batch {idx}/{total_batches} ({len(task_ids)} tasks)"
        port: int | None = None
        proc: subprocess.Popen | None = None
        rows: list[dict] = []
        failed = False
        try:
            port, mcp_path = self._start_scratch(scratch_dir, batch_label)
            batch_out = scratch_dir / "batch.jsonl"
            cmd = [
                sys.executable,
                "-I",
                str(HERE / "run_gate.py"),
                "run",
                "--mcp",
                str(mcp_path),
                "--out",
                str(batch_out),
                "--bank",
                str(self.bank),
                "--ids",
                ",".join(task_ids),
                "--node-pid-file",
                str(scratch_dir / "node.pid"),
                "--rss-cap-mb",
                str(self.args.rss_cap_mb),
                "--claude",
                self.args.claude,
                "--model",
                self.args.model,
                "--judge-model",
                self.args.judge_model,
                "--timeout",
                str(self.args.timeout),
                "--jobs",
                str(self.args.warm_jobs),
                "--max-turns",
                str(self.args.max_turns),
                "--max-steps",
                str(self.args.max_steps),
                "--stop-file",
                str(self.stop_file),
                "--build",
                f"{self.short_sha} debug",
            ]
            self.log(f"start {batch_label} on 127.0.0.1:{port} ({task_ids[0]} .. {task_ids[-1]})")
            proc = subprocess.Popen(
                cmd,
                cwd=self.repo_root,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                start_new_session=True,
            )
            with self.lock:
                self.active_procs.add(proc)
            tail_lines: list[str] = []
            assert proc.stdout is not None
            try:
                for line in proc.stdout:
                    s = line.rstrip()
                    if s:
                        tail_lines.append(s)
                        if len(tail_lines) > 20:
                            tail_lines.pop(0)
            finally:
                proc.stdout.close()
            rc = proc.wait()
            if batch_out.exists():
                for raw in batch_out.read_text(errors="replace").splitlines():
                    if not raw.strip():
                        continue
                    try:
                        rows.append(json.loads(raw))
                    except json.JSONDecodeError:
                        continue
            if rows:
                with self.lock:
                    with open(self.results_path, "a") as f:
                        for r in rows:
                            f.write(json.dumps(r) + "\n")
            cred_fail = next(
                (r for r in rows if str(r.get("fail_reason") or "").startswith("credential:")),
                None,
            )
            non_rl_infra = sum(
                1
                for r in rows
                if r.get("outcome") == "infra" and not str(r.get("fail_reason") or "").startswith("rate_limited:")
            )
            measured = sum(1 for r in rows if r.get("outcome") not in ("infra", "error"))
            if cred_fail is not None:
                self.stop_reason = f"credential refused ({cred_fail['fail_reason']})"
                self.stop_event.set()
                failed = True
                self.log(f"STOP {batch_label}: {self.stop_reason}")
            elif not rows and not self.stop_event.is_set() and not self.stop_file.exists():
                self.stop_reason = f"{batch_label} exited {rc} with 0 results: {' | '.join(tail_lines[-3:])}"
                self.stop_event.set()
                failed = True
                self.log(f"STOP {self.stop_reason}")
            elif rows and measured == 0 and non_rl_infra >= max(1, len(rows) // 2):
                self.stop_reason = f"{batch_label} had 0 measured outcomes ({_format_counts(rows)})"
                self.stop_event.set()
                failed = True
                self.log(f"STOP {self.stop_reason}")
            else:
                elapsed_min = (time.time() - self.started_at) / 60.0
                self.log(
                    f"done  {batch_label}: +{len(rows)} ({_format_counts(rows)}) | "
                    f"elapsed {elapsed_min:.1f}m | free {free_disk_gb(self.scratch_root):.1f} GB"
                )
            return len(rows)
        except Exception as exc:
            failed = True
            self.log(f"ERROR {batch_label}: {exc}")
            if not self.stop_event.is_set():
                self.stop_reason = str(exc)
                self.stop_event.set()
            return len(rows)
        finally:
            if proc is not None:
                with self.lock:
                    self.active_procs.discard(proc)
            if port is not None:
                stop_scratch_processes(scratch_dir, port)
                with self.lock:
                    self.active_scratches.pop(scratch_dir, None)
                self.ports.release(port)
            if not (self.args.keep_scratch and failed):
                shutil.rmtree(scratch_dir, ignore_errors=True)

    def _run_wave(self, phase: str, batches: list[list[str]]) -> int:
        if not batches:
            return 0
        workers = max(1, min(self.args.workers, len(batches)))
        self.log(f"{phase}: {len(batches)} batch(es) across {workers} worker(s) (per={self.args.per})")
        written = 0
        with cf.ThreadPoolExecutor(max_workers=workers) as ex:
            futs = [
                ex.submit(self._run_batch, phase, i + 1, len(batches), batch)
                for i, batch in enumerate(batches)
            ]
            for fut in cf.as_completed(futs):
                written += fut.result()
        return written

    def shutdown(self, signum: int, _frame: object) -> None:
        self.stop_reason = f"signal {signum}"
        self.stop_event.set()
        with self.lock:
            procs = list(self.active_procs)
            scratches = list(self.active_scratches.items())
        for p in procs:
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except OSError:
                try:
                    p.terminate()
                except OSError:
                    pass
        for scratch_dir, port in scratches:
            stop_scratch_processes(scratch_dir, port)

    def run(self) -> int:
        class _BankArgs:
            bank = str(self.bank)
            first = self.args.first
            shard = self.args.shard
            slice = None
            ids = None

        tasks = run_gate.bank_tasks(_BankArgs())
        if not tasks:
            raise SystemExit("run_top1k_local: bank produced 0 tasks")

        todo_sites = pending_sites(tasks, self.results_path)
        batches = site_batches(todo_sites, tasks, self.args.per)

        if self.args.dry_run:
            print(f"repo:    {self.repo_root} ({self.short_sha}, tree {self.tree[:12]})")
            print(f"bank:    {self.bank} ({len(tasks)} tasks, {len(tasks) // 2} sites)")
            print(f"out_dir: {self.out_dir}")
            print(f"node:    {self.node_bin} (exists={self.node_bin.exists()})")
            print(f"unb:     {self.unb_bin} (exists={self.unb_bin.exists()})")
            print(f"browser: {self.browser_bin} (exists={self.browser_bin.exists()})")
            print(f"signing: {self.signing_program}")
            print(f"claude:  {self.args.claude} (model={self.args.model}, judge={self.args.judge_model})")
            print(f"pending: {len(todo_sites)} site(s) in {len(batches)} batch(es), workers={self.args.workers}, per={self.args.per}")
            print(f"disk:    {free_disk_gb(self.scratch_root):.1f} GB free")
            return 0

        ensure_binaries(
            self.repo_root,
            self.node_bin,
            self.unb_bin,
            self.browser_bin,
            force_build=self.args.build,
            no_build=self.args.no_build,
        )

        # Install signal handlers only on the main thread (allows tests to call run() from any thread).
        if threading.current_thread() is threading.main_thread():
            signal.signal(signal.SIGINT, self.shutdown)
            signal.signal(signal.SIGTERM, self.shutdown)

        (self.out_dir / "driver.pid").write_text(f"{os.getpid()}\n")
        self.log(
            f"bench start commit={self.short_sha} tree={self.tree[:12]} runner={self.args.runner} "
            f"sites={self.args.first or len(tasks) // 2} workers={self.args.workers} per={self.args.per} "
            f"model={self.args.model} signing={self.signing_program}"
        )

        self._run_wave("pass1", batches)

        if not self.args.no_rerun and not self._should_stop():
            floor_verdicts: dict[str, str] = {}
            floor_path = Path(self.args.floor) if self.args.floor else DEFAULT_FLOOR
            if floor_path.exists():
                floor_verdicts = json.loads(floor_path.read_text()).get("verdicts") or {}
            again_list = run_gate.again_ids(tasks, run_gate.load_attempts(str(self.results_path)), floor_verdicts)
            if again_list:
                again_sites = list(dict.fromkeys(tid.split("#", 1)[0] for tid in again_list))
                (self.out_dir / "again.ids").write_text("\n".join(again_list) + "\n")
                rerun_batches = site_batches(again_sites, tasks, self.args.per)
                self._run_wave("again", rerun_batches)
            else:
                self.log("again: 0 tasks need a rerun")

        meta_path = write_meta(
            self.out_dir,
            runner=self.args.runner,
            tree=self.tree,
            commit=self.commit,
            run_id=self.run_id,
            sites=self.args.first,
            model=self.args.model,
            judge_model=self.args.judge_model,
            claude=self.args.claude,
            per=self.args.per,
            workers=self.args.workers,
        )

        score_md = self.out_dir / "score.md"
        score_cmd = [
            sys.executable,
            "-I",
            str(HERE / "run_gate.py"),
            "score",
            "--out",
            str(self.results_path),
            "--bank",
            str(self.bank),
            "--shard",
            self.args.shard,
            "--md",
            str(score_md),
        ]
        if self.args.first:
            score_cmd += ["--first", str(self.args.first)]
        score_res = subprocess.run(score_cmd, cwd=self.repo_root, capture_output=True, text=True)
        if score_res.stdout:
            summary_head = "\n".join(score_res.stdout.splitlines()[:8])
            self.log(f"score summary ({score_md}):\n{summary_head}")

        gate_rc = 0
        if self.args.check_gate and PROMOTION_GATE.exists():
            verdict_md = self.out_dir / "verdict.md"
            rereads_json = self.out_dir / "rereads.json"
            gate_cmd = [
                sys.executable,
                "-I",
                str(PROMOTION_GATE),
                "check",
                "--top1k-only",
                "--top1k-results",
                str(self.results_path),
                "--top1k-meta",
                str(meta_path),
                "--top1k-sites",
                str(self.bank),
                "--top1k-rereads",
                str(rereads_json),
                "--md",
                str(verdict_md),
            ]
            if self.args.floor:
                gate_cmd += ["--top1k-floor", str(self.args.floor)]
            gate = subprocess.run(gate_cmd, cwd=self.repo_root, capture_output=True, text=True)
            self.log(f"promotion_gate (exit {gate.returncode}):\n{(gate.stdout or '').strip()}")
            if self.args.strict_gate:
                gate_rc = gate.returncode

        if self.stop_reason:
            self.log(f"bench stopped early: {self.stop_reason}")
            return 2
        self.log(f"bench end elapsed={(time.time() - self.started_at) / 60.0:.1f}m")
        return gate_rc


def build_parser() -> argparse.ArgumentParser:
    tree_short = (git_output("rev-parse", "HEAD^{tree}") or "local")[:12]
    default_out = Path.home() / ".unbrowse-bench" / "top1k" / tree_short
    ap = argparse.ArgumentParser(description="Run the UNB-307 top-1,000 site benchmark locally.")
    ap.add_argument("--out-dir", default=str(default_out), help="output directory for results.jsonl, meta.json, score.md")
    ap.add_argument("--repo-root", default=str(REPO_ROOT), help="unbrowse-core checkout root")
    ap.add_argument("--bank", default=str(TOP1K_BANK), help="site list JSON (default: top-1000.json)")
    ap.add_argument("--first", type=int, help="only run the first N sites in rank order")
    ap.add_argument("--shard", default="0/1", help="optional shard filter i/n")
    ap.add_argument("--workers", type=int, default=4, help="concurrent scratch-node batches (default: 4)")
    ap.add_argument("--per", type=int, default=12, help="sites per fresh scratch node (default: 12)")
    ap.add_argument("--warm-jobs", type=int, default=3, help="concurrent warm tasks per scratch node (default: 3)")
    ap.add_argument("--claude", default="claude", help="Claude CLI or agent_cli.py wrapper (default: claude)")
    ap.add_argument("--model", default="sonnet", help="client model (default: sonnet)")
    ap.add_argument("--judge-model", default="sonnet", help="judge model (default: sonnet)")
    ap.add_argument("--timeout", type=int, default=1200, help="per-task timeout seconds (default: 1200)")
    ap.add_argument("--rss-cap-mb", type=int, default=run_gate.RSS_CAP_MB, help="node RSS cap MB (default: 2560)")
    ap.add_argument("--max-turns", type=int, default=40, help="max agent turns (default: 40)")
    ap.add_argument("--max-steps", type=int, default=25, help="prompt max steps (default: 25)")
    ap.add_argument("--port-base", type=int, default=18200, help="starting port for scratch nodes (default: 18200)")
    ap.add_argument("--runner", default=default_runner_name(), help="runner label recorded in meta.json")
    ap.add_argument("--floor", help="optional promoted-1k.json floor for reruns and gate check")
    ap.add_argument("--no-rerun", action="store_true", help="skip the single rerun pass (`run_gate.py again`)")
    ap.add_argument("--check-gate", action="store_true", help="run promotion_gate.py check --top1k-only after scoring")
    ap.add_argument("--strict-gate", action="store_true", help="exit non-zero when --check-gate refuses")
    ap.add_argument("--build", action="store_true", help="build debug node, unb, and agent-browser before starting")
    ap.add_argument("--no-build", action="store_true", help="refuse to run if debug binaries are missing")
    ap.add_argument("--node", help="path to debug unbrowse-node binary")
    ap.add_argument("--unb", help="path to debug unb binary")
    ap.add_argument("--browser", help="path to debug agent-browser binary")
    ap.add_argument("--signing-program", help="path to Node 25+ binary for scratch-node.sh")
    ap.add_argument("--scratch-script", default=str(DEFAULT_SCRATCH), help="path to scratch-node.sh")
    ap.add_argument("--scratch-root", default=default_scratch_root(), help="short temp dir for scratch nodes")
    ap.add_argument("--keep-scratch", action="store_true", help="keep scratch dir when a batch fails")
    ap.add_argument("--min-free-gb", type=float, default=2.0, help="stop starting batches below this free disk GB")
    ap.add_argument("--daemon", action="store_true", help="detach into a new session writing to <out-dir>/nohup.log")
    ap.add_argument("--dry-run", action="store_true", help="print plan and resolved tools without running")
    return ap


def raise_nofile_limit(target: int = 16384) -> None:
    """Raise RLIMIT_NOFILE so scratch nodes + parallel warm MCP clients never hit macOS's 256 FD default."""
    try:
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        want = target if hard == resource.RLIM_INFINITY else min(target, hard)
        if want > soft:
            resource.setrlimit(resource.RLIMIT_NOFILE, (want, hard))
    except (OSError, ValueError):
        pass


def main(argv: list[str] | None = None) -> int:
    raise_nofile_limit()
    raw_argv = list(sys.argv[1:] if argv is None else argv)
    args = build_parser().parse_args(raw_argv)
    if args.workers < 1:
        raise SystemExit("--workers must be >= 1")
    if args.per < 1:
        raise SystemExit("--per must be >= 1")
    if args.daemon:
        out_dir = Path(args.out_dir).resolve()
        out_dir.mkdir(parents=True, exist_ok=True)
        child_argv = [sys.executable, str(Path(__file__).resolve()), *[a for a in raw_argv if a != "--daemon"]]
        log_path = out_dir / "nohup.log"
        with open(log_path, "a") as log_f:
            proc = subprocess.Popen(
                child_argv,
                stdin=subprocess.DEVNULL,
                stdout=log_f,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                close_fds=True,
            )
        print(f"detached pid={proc.pid} out_dir={out_dir} log={out_dir / 'driver.log'}", flush=True)
        return 0
    driver = LocalBenchDriver(args)
    return driver.run()


if __name__ == "__main__":
    sys.exit(main())
