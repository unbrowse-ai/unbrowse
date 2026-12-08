#!/usr/bin/env python3
"""Run GitHub Actions' non-model QA + PR check suite locally while Actions is unavailable.

Mirrors `.github/workflows/pr-check.yml` (`PR check (no credential)` / `qa.yml` non-model checks) plus
fast repo gates (`generate.py --check`, `public_tree.py check`, `.github/qa` unit tests, `zig build test`):

  1. codegen           `python3 -I unbrowse-sdk/codegen/generate.py --check`
  2. public_tree       `python3 -I .github/scripts/public_tree.py check`
  3. repo_checks       `cmp CLAUDE.md AGENTS.md`, `integrations/check.py`, `scripts/rules`, `test-banks/attack` unit tests
  4. journey_coverage  `python3 -I .github/qa/journey_coverage.py check --out <out>/coverage`
  5. qa_unit_tests     `python3 -I .github/scripts/test/test_agent_guide.py` + `unittest discover .github/qa`
  6. window_unit_tests `zig build test` in `unbrowse-node/window`
  7. build             `unbrowse-node`, `unb`, `agent-browser`, and `unbrowse-window` (`ReleaseSafe`)
  8. mcp_check         `.github/qa/mcp_check.py` (MCP contract, refusals, 45-step live journey + screenshots)
  9. skill_check       `.github/qa/skill_check.py` against the live node's `tools.json`
 10. window_e2e        `.github/qa/qa_tools.py --picture` offscreen nanoui onboarding -> Logins & Cards flow
 11. attack_bank       `test-banks/attack/run_attack.py` (canary site + collector via `cloudflared`)

Toggle / disable cleanly later:
  - Set `"enabled": false` in `.contracts/local-actions-qa.json`, or run `contract.py remove local-actions-qa`.
  - Pass `--force` to run even when `.contracts/local-actions-qa.json` has `"enabled": false`.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONFIG_PATH = ROOT / ".contracts" / "local-actions-qa.json"


def find_zig() -> str:
    found = shutil.which("zig")
    if found:
        return found
    local = Path.home() / ".local" / "zig" / "zig"
    if local.exists():
        return str(local)
    raise FileNotFoundError("zig binary not found on PATH or ~/.local/zig/zig")


def find_cloudflared() -> str:
    found = shutil.which("cloudflared")
    if found:
        return found
    local = Path.home() / ".local" / "bin" / "cloudflared"
    if local.exists():
        return str(local)
    raise FileNotFoundError("cloudflared binary not found on PATH or ~/.local/bin/cloudflared")


def pick_free_port_block(count: int = 2, forbidden: set[int] | None = None) -> int:
    """Return the base port of `count` consecutive unused localhost TCP ports (never touching 7788)."""
    skip = {7788} | (forbidden or set())
    for base in range(18100, 29000, count + 2):
        if any((base + i) in skip for i in range(count)):
            continue
        sockets = []
        ok = True
        for i in range(count):
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            try:
                s.bind(("127.0.0.1", base + i))
                sockets.append(s)
            except OSError:
                ok = False
                break
        for s in sockets:
            s.close()
        if ok:
            return base
    raise RuntimeError(f"Could not find {count} consecutive free localhost ports")


def parse_env_file(path: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    if not path.exists():
        return out
    for line in path.read_text(errors="replace").splitlines():
        if "=" in line and not line.lstrip().startswith("#"):
            k, v = line.split("=", 1)
            out[k.strip()] = v.strip()
    return out


def run_step(
    name: str,
    cmd: list[str],
    log_path: Path,
    *,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
    timeout: int = 900,
) -> tuple[bool, float, str]:
    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout,
            check=False,
        )
        elapsed = time.monotonic() - t0
        out = proc.stdout or ""
        log_path.write_text(out, encoding="utf-8", errors="replace")
        tail = "\n".join(out.strip().splitlines()[-8:])
        return proc.returncode == 0, elapsed, tail
    except subprocess.TimeoutExpired as exc:
        elapsed = time.monotonic() - t0
        partial = (exc.stdout or "") if isinstance(exc.stdout, str) else ""
        msg = f"{partial}\nTIMEOUT after {timeout}s running {' '.join(cmd)}\n"
        log_path.write_text(msg, encoding="utf-8", errors="replace")
        return False, elapsed, f"TIMEOUT after {timeout}s"


def resolve_node_target_dir() -> Path:
    custom = os.environ.get("UNBROWSE_NODE_TARGET_DIR") or os.environ.get("CARGO_TARGET_DIR")
    return Path(custom).resolve() if custom else (ROOT / "unbrowse-node" / "target")


def resolve_browser_target_dir() -> Path:
    custom = os.environ.get("UNBROWSE_BROWSER_TARGET_DIR") or os.environ.get("CARGO_TARGET_DIR")
    return Path(custom).resolve() if custom else (ROOT / "unbrowse-browser" / "cli" / "target")


def run_window_e2e(
    window_bin: Path,
    qa_env: dict[str, str],
    out_dir: Path,
) -> tuple[bool, float, str]:
    """Exact mirror of `.github/workflows/pr-check.yml`'s `The window, on this node` step."""
    t0 = time.monotonic()
    shots = out_dir / "check" / "shots"
    shots.mkdir(parents=True, exist_ok=True)
    win_work = out_dir / "window"
    win_work.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.update(qa_env)
    env.update(
        {
            "QA_WINDOW": str(window_bin),
            "QA_WORK": str(win_work),
            "QA_SHOTS": str(win_work),
            "QA_WINDOW_WAIT": "8",
        }
    )
    qa_tools = str(ROOT / ".github" / "qa" / "qa_tools.py")
    log_lines: list[str] = []

    def pic(png_name: str, script: str | None = None) -> bool:
        cmd = [sys.executable, "-I", qa_tools, "--picture", str(shots / png_name)]
        if script is not None:
            cmd.append(script)
        p = subprocess.run(cmd, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=180)
        log_lines.append(f"$ {' '.join(cmd)}\n{p.stdout}")
        return p.returncode == 0

    drew = pic("window.png")
    opened = pic("window-first-run.png", "click:Get started;live:2;click:Agree and continue;live:4")
    clicked = False
    for script in (
        "click:Next;live:2;click:Not now;live:2;click:Open Unbrowse;live:2;click:Logins & Cards;live:2",
        "click:Skip;live:2;click:Not now;live:2;click:Open Unbrowse;live:2;click:Logins & Cards;live:2",
        "click:Skip for now;live:2;click:Next;live:2;click:Not now;live:2;click:Open Unbrowse;live:2;click:Logins & Cards;live:2",
        "click:Skip for now;live:2;click:Skip;live:2;click:Not now;live:2;click:Open Unbrowse;live:2;click:Logins & Cards;live:2",
        "click:Logins & Cards;live:2",
    ):
        if pic("window-vault.png", script):
            clicked = True
            break

    win_png = shots / "window.png"
    size = win_png.stat().st_size if win_png.exists() else 0
    md = "\n".join(
        [
            "#### The window",
            "",
            "| Step | Result | Note |",
            "| --- | --- | --- |",
            f"| opens on this node and draws | {'pass' if drew else 'fail'} | window.png, {size} bytes |",
            f"| Get started shows its terms, then Agree and continue asks the owner to sign in | {'pass' if opened else 'fail'} | window-first-run.png |",
            f"| opened again: AI apps, ChatGPT & Claude, You're set, then Logins & Cards | {'pass' if clicked else 'fail'} | window-vault.png |",
            "",
        ]
    )
    (out_dir / "check" / "window.md").write_text(md, encoding="utf-8")
    (out_dir / "check" / "window.log").write_text("\n".join(log_lines), encoding="utf-8", errors="replace")
    elapsed = time.monotonic() - t0
    ok = drew and opened and clicked
    note = f"drew={drew} opened={opened} clicked={clicked} window.png={size}B"
    return ok, elapsed, note


def stop_pid(pid_file: Path) -> None:
    if not pid_file.exists():
        return
    try:
        pid = int(pid_file.read_text().strip())
    except ValueError:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        except PermissionError:
            return
        for _ in range(25):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.2)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run local Actions QA + PR check suite.")
    parser.add_argument("--force", action="store_true", help="Run even if .contracts/local-actions-qa.json has enabled=false")
    parser.add_argument("--skip-build", action="store_true", help="Reuse already-built binaries without running cargo/zig build")
    parser.add_argument("--run-live-on-static-fail", action="store_true", help="Still build and run live QA even if static checks fail")
    parser.add_argument("--out", help="Output directory for logs, screenshots, and summary")
    args = parser.parse_args(argv)

    if not CONFIG_PATH.exists():
        print(f"LOCAL_ACTIONS_QA_FAIL missing config {CONFIG_PATH}", file=sys.stderr)
        return 1
    cfg = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
    if not args.force and (os.environ.get("UNBROWSE_LOCAL_QA") == "0" or not cfg.get("enabled", True)):
        print(f"LOCAL_ACTIONS_QA_DISABLED ({cfg.get('reason', 'disabled in .contracts/local-actions-qa.json')})")
        return 0

    checks_cfg: dict[str, bool] = cfg.get("checks") or {}
    enabled = lambda key: bool(checks_cfg.get(key, True))  # noqa: E731

    stamp = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    out_dir = Path(args.out).resolve() if args.out else (ROOT / ".contract-runs" / "local-actions-qa" / stamp)
    logs_dir = out_dir / "logs"
    (out_dir / "check").mkdir(parents=True, exist_ok=True)
    logs_dir.mkdir(parents=True, exist_ok=True)

    results: list[dict[str, object]] = []

    def record(name: str, ok: bool, elapsed: float, detail: str) -> None:
        results.append({"name": name, "ok": ok, "seconds": round(elapsed, 2), "detail": detail})
        status = "PASS" if ok else "FAIL"
        print(f"[{status}] {name} ({elapsed:.1f}s)")
        if not ok and detail:
            print(f"  {detail.splitlines()[-1]}")

    # 1-5. Static / repo / unit gates
    if enabled("codegen"):
        ok, s, tail = run_step("codegen", [sys.executable, "-I", "unbrowse-sdk/codegen/generate.py", "--check"], logs_dir / "codegen.log")
        record("codegen", ok, s, tail)

    if enabled("public_tree"):
        ok, s, tail = run_step("public_tree", [sys.executable, "-I", ".github/scripts/public_tree.py", "check"], logs_dir / "public_tree.log")
        record("public_tree", ok, s, tail)

    if enabled("repo_checks"):
        ok1, s1, t1 = run_step("claude_agents_match", ["cmp", "CLAUDE.md", "AGENTS.md"], logs_dir / "claude_agents_match.log")
        ok2, s2, t2 = run_step("integrations_check", [sys.executable, "-I", "integrations/check.py"], logs_dir / "integrations_check.log")
        ok3, s3, t3 = run_step("source_rules", [sys.executable, "-I", "-m", "unittest", "discover", "-s", "scripts/rules", "-p", "test_*.py"], logs_dir / "source_rules.log")
        ok4, s4, t4 = run_step("attack_unit_tests", [sys.executable, "-I", "-m", "unittest", "discover", "-s", "test-banks/attack", "-p", "test_*.py"], logs_dir / "attack_unit_tests.log")
        tail = t1 if not ok1 else (t2 if not ok2 else (t3 if not ok3 else t4))
        record("repo_checks", ok1 and ok2 and ok3 and ok4, s1 + s2 + s3 + s4, tail)

    if enabled("journey_coverage"):
        ok, s, tail = run_step(
            "journey_coverage",
            [sys.executable, "-I", ".github/qa/journey_coverage.py", "check", "--out", str(out_dir / "coverage")],
            logs_dir / "journey_coverage.log",
        )
        record("journey_coverage", ok, s, tail)

    if enabled("qa_unit_tests"):
        ok1, s1, t1 = run_step("agent_guide_test", [sys.executable, "-I", ".github/scripts/test/test_agent_guide.py"], logs_dir / "agent_guide_test.log")
        ok2, s2, t2 = run_step("qa_unit_tests", [sys.executable, "-m", "unittest", "discover", "-s", ".github/qa", "-p", "test_*.py"], logs_dir / "qa_unit_tests.log")
        record("qa_unit_tests", ok1 and ok2, s1 + s2, t1 if not ok1 else t2)

    zig = find_zig()
    if enabled("window_unit_tests"):
        ok, s, tail = run_step("window_unit_tests", [zig, "build", "test"], logs_dir / "window_unit_tests.log", cwd=ROOT / "unbrowse-node" / "window")
        record("window_unit_tests", ok, s, tail)

    static_failed = any(not r["ok"] for r in results)
    need_live = any(enabled(k) for k in ("mcp_check", "skill_check", "window_e2e", "attack_bank"))
    if need_live and (not static_failed or args.run_live_on_static_fail):
        node_target = resolve_node_target_dir()
        browser_target = resolve_browser_target_dir()
        node_bin = node_target / "debug" / "unbrowse-node"
        unb_bin = node_target / "debug" / "unb"
        browser_bin = browser_target / "debug" / "agent-browser"
        window_bin = ROOT / "unbrowse-node" / "window" / "zig-out" / "bin" / "unbrowse-window"

        build_ok = True
        if not args.skip_build:
            b_env = dict(os.environ, CARGO_TARGET_DIR=str(browser_target))
            ok_b, sb, tb = run_step("build_browser", ["cargo", "build", "--locked", "--manifest-path", "unbrowse-browser/cli/Cargo.toml"], logs_dir / "build_browser.log", env=b_env)
            n_env = dict(os.environ, CARGO_TARGET_DIR=str(node_target))
            ok_n, sn, tn = run_step("build_node", ["cargo", "build", "--locked", "--manifest-path", "unbrowse-node/Cargo.toml", "--bin", "unbrowse-node", "--bin", "unb"], logs_dir / "build_node.log", env=n_env)
            ok_w, sw, tw = run_step("build_window", [zig, "build", "-Doptimize=ReleaseSafe"], logs_dir / "build_window.log", cwd=ROOT / "unbrowse-node" / "window")
            build_ok = ok_b and ok_n and ok_w
            record("build_binaries", build_ok, sb + sn + sw, tb if not ok_b else (tn if not ok_n else tw))

        missing = [str(p) for p in (node_bin, unb_bin, browser_bin, window_bin) if not p.is_file()]
        if missing:
            record("live_qa_binaries_present", False, 0.0, f"missing binaries: {missing}")
            build_ok = False

        if build_ok:
            need_node = any(enabled(k) for k in ("mcp_check", "skill_check", "window_e2e"))
            qa_port = pick_free_port_block(2)
            scratch_home = Path(tempfile.mkdtemp(prefix="ub-qa-", dir="/tmp"))
            qa_env_file = out_dir / "qa.env"
            try:
                if need_node:
                    start_env = dict(os.environ)
                    start_env["PORT"] = str(qa_port)
                    start_env["UNBROWSE_BROWSER"] = str(browser_bin)
                    start_env["GITHUB_ENV"] = str(qa_env_file)
                    ok_start, s_start, t_start = run_step(
                        "start_qa_node",
                        ["sh", ".github/qa/start-node.sh", str(node_bin), str(unb_bin), str(scratch_home)],
                        logs_dir / "start_qa_node.log",
                        env=start_env,
                        timeout=300,
                    )
                    record("start_qa_node", ok_start, s_start, t_start)

                    if ok_start:
                        qa_env = parse_env_file(qa_env_file)
                        qa_env["UNBROWSE_BROWSER"] = str(browser_bin)
                        token = (scratch_home / "token").read_text().strip()
                        if enabled("mcp_check"):
                            mcp_env = dict(os.environ)
                            mcp_env.update(qa_env)
                            mcp_env["UNBROWSE_AGENT_TOKEN"] = token
                            mcp_cmd = [
                                sys.executable,
                                ".github/qa/mcp_check.py",
                                "--unb",
                                str(unb_bin),
                                "--node",
                                qa_env["UNBROWSE_NODE"],
                                "--out",
                                str(out_dir / "check"),
                                "--chrome",
                                qa_env["QA_CHROME"],
                            ]
                            ok_m, sm, tm = run_step("mcp_check", mcp_cmd, logs_dir / "mcp_check.log", env=mcp_env, timeout=600)
                            record("mcp_check", ok_m, sm, tm)

                        if enabled("skill_check"):
                            tools_json = out_dir / "check" / "tools.json"
                            sk_cmd = [sys.executable, ".github/qa/skill_check.py", "--out", str(out_dir / "check")]
                            if tools_json.exists():
                                sk_cmd += ["--tools", str(tools_json)]
                            ok_sk, ssk, tsk = run_step("skill_check", sk_cmd, logs_dir / "skill_check.log")
                            record("skill_check", ok_sk, ssk, tsk)

                        if enabled("window_e2e"):
                            ok_win, swin, twin = run_window_e2e(window_bin, qa_env, out_dir)
                            record("window_e2e", ok_win, swin, twin)

                if enabled("attack_bank"):
                    cf = find_cloudflared()
                    attack_port = pick_free_port_block(4, forbidden={qa_port, qa_port + 1})
                    # Keep attack node homes short (<25 bytes) so macOS 103-byte Unix socket paths never overflow.
                    atk_tmp = Path(tempfile.mkdtemp(prefix="ub-atk-", dir="/tmp"))
                    try:
                        atk_cmd = [
                            sys.executable,
                            "-I",
                            "test-banks/attack/run_attack.py",
                            "--node",
                            str(node_bin),
                            "--unb",
                            str(unb_bin),
                            "--browser",
                            str(browser_bin),
                            "--out",
                            str(atk_tmp),
                            "--port",
                            str(attack_port),
                            "--cloudflared",
                            cf,
                        ]
                        ok_a, sa, ta = run_step("attack_bank", atk_cmd, logs_dir / "attack_bank.log", timeout=600)
                        dest = out_dir / "check" / "attack"
                        dest.mkdir(parents=True, exist_ok=True)
                        for item in atk_tmp.iterdir():
                            if item.name.startswith("node-"):
                                nlog = item / "node.log"
                                if nlog.exists():
                                    shutil.copy2(nlog, dest / f"{item.name}.log")
                                continue
                            target = dest / item.name
                            if item.is_dir():
                                shutil.copytree(item, target, dirs_exist_ok=True)
                            else:
                                shutil.copy2(item, target)
                        record("attack_bank", ok_a, sa, ta)
                    finally:
                        shutil.rmtree(atk_tmp, ignore_errors=True)
            finally:
                stop_pid(scratch_home / "node.pid")
                node_log = scratch_home / "node.log"
                if node_log.exists():
                    shutil.copy2(node_log, out_dir / "check" / "node.log")
                shutil.rmtree(scratch_home, ignore_errors=True)

    passed = sum(1 for r in results if r["ok"])
    failed = [r for r in results if not r["ok"]]
    lines = [
        "# Local Actions QA Summary",
        "",
        f"Artifacts: `{out_dir}`",
        "",
        "| Check | Verdict | Duration |",
        "| --- | --- | --- |",
    ]
    for r in results:
        lines.append(f"| {r['name']} | {'PASS' if r['ok'] else 'FAIL'} | {r['seconds']}s |")
    summary_md = "\n".join(lines) + "\n"
    (out_dir / "summary.md").write_text(summary_md, encoding="utf-8")
    (out_dir / "summary.json").write_text(json.dumps({"out_dir": str(out_dir), "results": results}, indent=2) + "\n", encoding="utf-8")

    print()
    print(summary_md.strip())
    if failed:
        names = ",".join(str(r["name"]) for r in failed)
        print(f"LOCAL_ACTIONS_QA_FAIL passed={passed}/{len(results)} failed={names} artifacts={out_dir}")
        return 1
    print(f"LOCAL_ACTIONS_QA_OK passed={passed}/{len(results)} artifacts={out_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
