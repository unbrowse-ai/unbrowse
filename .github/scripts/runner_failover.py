#!/usr/bin/env python3
"""Two-way Boat <-> Steam Machine runner routing and failover controller for GitHub Actions.

Monitors:
  1. Boat sandbox start availability (`boat --no-update --json limits --all`)
  2. Online self-hosted Steam Machine runners (`gh api repos/<repo>/actions/runners`)

And keeps repository variables `CI_LINUX_SMALL`, `CI_LINUX_MEDIUM`, `CI_LINUX_LARGE` aligned with
`spec/app/runner_failover.qnt`:
  - `steam_small_boat_heavy` (default): Steam Machine handles fast `small` jobs (saving ~70-80% of
    Boat starts), Boat handles `medium`/`large` heavy jobs. If Boat caps or fails, all 3 tiers fail
    over immediately to Steam Machine; if Steam Machine goes offline, all 3 tiers fail over
    immediately to Boat. Returning heavy tiers from Steam Machine to Boat requires 2 consecutive
    healthy Boat probes (`recovery_hysteresis=2`) to avoid flapping at rolling-window resets.
  - `boat_primary`: Boat for all 3 tiers when healthy, Steam Machine when Boat is capped/unavailable.
  - `steam_all`: Steam Machine for all 3 tiers when online, Boat when Steam Machine is offline.

Usage:
  runner_failover.py status [--repo unbrowse-ai/unbrowse-core]
  runner_failover.py sync [--repo unbrowse-ai/unbrowse-core] [--dry-run] [--policy steam_small_boat_heavy]
  runner_failover.py install-launchd [--interval 120] [--repo unbrowse-ai/unbrowse-core]
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import plistlib
import shutil
import subprocess
import sys
from pathlib import Path

DEFAULT_REPO = "unbrowse-ai/unbrowse-core"
STEAM_LABELS = ["self-hosted", "Linux", "X64", "steam-machine"]
STEAM_JSON = json.dumps(STEAM_LABELS, separators=(",", ":"))
STEAM_HEAVY_LABELS = ["self-hosted", "Linux", "X64", "steam-machine-heavy"]
STEAM_HEAVY_JSON = json.dumps(STEAM_HEAVY_LABELS, separators=(",", ":"))
BOAT_SMALL_JSON = json.dumps("boat-small")
BOAT_MEDIUM_JSON = json.dumps("boat")
BOAT_LARGE_JSON = json.dumps("boat-large")
VAR_NAMES = ("CI_LINUX_SMALL", "CI_LINUX_MEDIUM", "CI_LINUX_LARGE")
DEFAULT_STATE_FILE = Path.home() / ".local" / "state" / "unbrowse-runner-failover" / "state.json"
LAUNCHD_LABEL = "com.unbrowse.runner-failover"
LAUNCHD_SCRIPT_DIR = Path.home() / ".local" / "share" / "unbrowse-runner-failover"
LAUNCHD_LOG_DIR = Path.home() / ".local" / "state" / "unbrowse-runner-failover"


def find_bin(name: str, extra: tuple[Path, ...] = ()) -> str:
    found = shutil.which(name)
    if found:
        return found
    for candidate in extra:
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    raise FileNotFoundError(f"{name} binary not found on PATH")


def boat_is_available(limits: dict | None, min_day_headroom: int = 10) -> tuple[bool, str]:
    """Read `boat --no-update --json limits --all` and return (available, reason).

    Note: Boat keeps `canStart: true` even when `startWindowFull` is set (cap reached), so
    `startWindowFull` and `starts.day.remaining` must be checked explicitly.
    """
    if not isinstance(limits, dict):
        return False, "boat limits payload missing or invalid"
    if not limits.get("canStart", False):
        why = limits.get("blockedReason") or limits.get("startBlockedReason") or "canStart=false"
        return False, f"boat blocked ({why})"
    if limits.get("blockedReason"):
        return False, f"boat blockedReason={limits['blockedReason']}"
    if limits.get("startBlockedReason"):
        return False, f"boat startBlockedReason={limits['startBlockedReason']}"
    sw = limits.get("startWindowFull")
    if sw:
        cause = sw.get("cause") if isinstance(sw, dict) else "full"
        frees = sw.get("freesAt") if isinstance(sw, dict) else ""
        return False, f"boat startWindowFull (cause={cause}, freesAt={frees})"

    starts = limits.get("starts") or {}
    if not starts.get("unlimited", False):
        day = starts.get("day") or {}
        hour = starts.get("hour") or {}
        rem_day = day.get("remaining")
        rem_hour = hour.get("remaining")
        wallet_bal = float((limits.get("wallet") or {}).get("balanceDollars") or 0.0)
        keep_going = limits.get("keepGoing") or {}
        overage_available = wallet_bal > 0.0 or (
            bool(keep_going.get("enabled")) and not bool(keep_going.get("capReached"))
        )
        if isinstance(rem_day, (int, float)) and rem_day < min_day_headroom and not overage_available:
            return False, f"boat day headroom low ({rem_day} < {min_day_headroom}, no wallet/overage)"
        if isinstance(rem_hour, (int, float)) and rem_hour <= 0 and not overage_available:
            return False, "boat hour starts exhausted (0 remaining, no wallet/overage)"
        return True, f"boat healthy (day_remaining={rem_day}, hour_remaining={rem_hour})"

    return True, "boat healthy (unlimited)"


def count_online_steam(
    runners: list[dict] | None,
    required_labels: tuple[str, ...] = ("self-hosted", "linux", "x64", "steam-machine"),
) -> tuple[int, int]:
    """Return (online_count, idle_count) for Steam Machine runners."""
    if not isinstance(runners, list):
        return 0, 0
    need = {label.lower() for label in required_labels}
    online, idle = 0, 0
    for r in runners:
        labels = {str(lbl.get("name", "")).lower() for lbl in (r.get("labels") or [])}
        if not need <= labels:
            continue
        if r.get("status") == "online":
            online += 1
            if not r.get("busy"):
                idle += 1
    return online, idle


def _labels(value: str | None) -> set[str]:
    """A runs-on value may be one JSON string or a list of exact labels."""
    if not value:
        return set()
    try:
        parsed = json.loads(value)
    except (TypeError, ValueError):
        # Older state may contain an unquoted runner name.
        parsed = value
    if isinstance(parsed, str):
        parsed = [parsed]
    if not isinstance(parsed, list) or not all(isinstance(label, str) for label in parsed):
        return set()
    return {label.lower() for label in parsed}


def _is_steam(value: str | None) -> bool:
    return bool(_labels(value) & {"self-hosted", "steam-machine", "steam-machine-heavy"})


def _is_steam_heavy(value: str | None) -> bool:
    return "steam-machine-heavy" in _labels(value)


def decide_targets(
    boat_ok: bool,
    steam_online: int,
    current: dict[str, str],
    boat_recovery_streak: int,
    *,
    policy: str = "steam_small_boat_heavy",
    recovery_hysteresis: int = 2,
    steam_heavy_online: int = 0,
) -> tuple[dict[str, str], int, str]:
    """Pure transition function matching `spec/app/runner_failover.qnt`."""
    steam_ok = steam_online > 0
    cur_small = current.get("CI_LINUX_SMALL") or BOAT_SMALL_JSON
    cur_med = current.get("CI_LINUX_MEDIUM") or BOAT_MEDIUM_JSON
    cur_lrg = current.get("CI_LINUX_LARGE") or BOAT_LARGE_JSON
    already_heavy_pinned = _is_steam_heavy(cur_med) or _is_steam_heavy(cur_lrg)
    steam_heavy_target = STEAM_HEAVY_JSON if (steam_heavy_online > 0 or already_heavy_pinned) else STEAM_JSON

    if not boat_ok and not steam_ok:
        return (
            {"CI_LINUX_SMALL": cur_small, "CI_LINUX_MEDIUM": cur_med, "CI_LINUX_LARGE": cur_lrg},
            0,
            "hold: both Boat and Steam Machine unavailable",
        )

    if not boat_ok and steam_ok:
        heavy_note = f", {steam_heavy_online} heavy slot(s)" if steam_heavy_online > 0 else ""
        return (
            {"CI_LINUX_SMALL": STEAM_JSON, "CI_LINUX_MEDIUM": steam_heavy_target, "CI_LINUX_LARGE": steam_heavy_target},
            0,
            f"failover->steam: Boat unavailable, {steam_online} steam-machine runner(s) online{heavy_note}",
        )

    if boat_ok and not steam_ok:
        return (
            {"CI_LINUX_SMALL": BOAT_SMALL_JSON, "CI_LINUX_MEDIUM": BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": BOAT_LARGE_JSON},
            recovery_hysteresis,
            "failover->boat: Steam Machine offline (0 online), Boat healthy",
        )

    # Both Boat and Steam Machine are healthy.
    if policy == "steam_all":
        return (
            {"CI_LINUX_SMALL": STEAM_JSON, "CI_LINUX_MEDIUM": steam_heavy_target, "CI_LINUX_LARGE": steam_heavy_target},
            recovery_hysteresis,
            f"steady(steam_all): {steam_online} steam-machine runner(s) online",
        )

    heavy_currently_steam = _is_steam(cur_med) or _is_steam(cur_lrg)
    small_currently_steam = _is_steam(cur_small)
    if policy == "boat_primary":
        needs_recovery = heavy_currently_steam or small_currently_steam
        next_streak = min(recovery_hysteresis, boat_recovery_streak + 1) if needs_recovery else recovery_hysteresis
        if needs_recovery and next_streak < recovery_hysteresis:
            return (
                {"CI_LINUX_SMALL": cur_small, "CI_LINUX_MEDIUM": cur_med, "CI_LINUX_LARGE": cur_lrg},
                next_streak,
                f"hysteresis({next_streak}/{recovery_hysteresis}): waiting for consecutive healthy Boat probes",
            )
        return (
            {"CI_LINUX_SMALL": BOAT_SMALL_JSON, "CI_LINUX_MEDIUM": BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": BOAT_LARGE_JSON},
            recovery_hysteresis,
            "steady(boat_primary): Boat healthy",
        )

    if policy != "steam_small_boat_heavy":
        raise ValueError(f"unknown policy: {policy!r}")

    # Default policy (`steam_small_boat_heavy`), matching `spec/app/runner_failover.qnt`.
    next_streak = min(recovery_hysteresis, boat_recovery_streak + 1) if heavy_currently_steam else recovery_hysteresis
    if heavy_currently_steam and next_streak < recovery_hysteresis:
        return (
            {"CI_LINUX_SMALL": STEAM_JSON, "CI_LINUX_MEDIUM": steam_heavy_target, "CI_LINUX_LARGE": steam_heavy_target},
            next_streak,
            f"hysteresis({next_streak}/{recovery_hysteresis}): Boat recovering, holding heavy tiers on Steam",
        )
    return (
        {"CI_LINUX_SMALL": STEAM_JSON, "CI_LINUX_MEDIUM": BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": BOAT_LARGE_JSON},
        recovery_hysteresis,
        f"steady(steam_small_boat_heavy): small->steam ({steam_online} online), medium/large->boat",
    )


def probe_boat(boat_bin: str, min_day_headroom: int = 10) -> tuple[bool, str]:
    try:
        proc = subprocess.run(
            [boat_bin, "--no-update", "--json", "limits", "--all"],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=25,
            check=False,
        )
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or ["non-zero exit"]
            return False, f"boat cli exit {proc.returncode}: {err[0]}"
        payload = json.loads(proc.stdout)
        return boat_is_available(payload, min_day_headroom=min_day_headroom)
    except Exception as exc:  # noqa: BLE001
        return False, f"boat probe error: {exc}"


def probe_steam(gh_bin: str, repo: str) -> tuple[int, int, int, str]:
    try:
        runners: list = []
        seen = set()
        total = None
        page = 1
        while True:
            proc = subprocess.run(
                [gh_bin, "api", f"repos/{repo}/actions/runners?per_page=100&page={page}"],
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=25,
                check=False,
            )
            if proc.returncode != 0:
                err = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or ["non-zero exit"]
                return 0, 0, 0, f"gh runners api exit {proc.returncode}: {err[0]}"
            data = json.loads(proc.stdout)
            batch = data["runners"]
            count = data.get("total_count")
            if not isinstance(batch, list) or len(batch) > 100:
                raise ValueError("invalid runner page")
            if page == 1 and count is None and len(batch) < 100:
                count = len(batch)
            if type(count) is not int or count < 0:
                raise ValueError("invalid runner count")
            if total is None:
                total = count
            if count != total or len(batch) != min(100, total - len(runners)):
                raise ValueError("incomplete or changing runner inventory")
            for runner in batch:
                if "id" in runner:
                    if runner["id"] in seen:
                        raise ValueError("duplicate runner")
                    seen.add(runner["id"])
            runners.extend(batch)
            if len(runners) == total:
                break
            page += 1
        online, idle = count_online_steam(runners)
        heavy_online, _ = count_online_steam(runners, ("self-hosted", "linux", "x64", "steam-machine-heavy"))
        return online, idle, heavy_online, f"{online} online ({heavy_online} heavy), {idle} idle"
    except Exception as exc:  # noqa: BLE001
        return 0, 0, 0, f"steam probe error: {exc}"


def read_repo_vars(gh_bin: str, repo: str) -> dict[str, str]:
    proc = subprocess.run(
        [gh_bin, "variable", "list", "--repo", repo, "--json", "name,value"],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=25,
        check=True,
    )
    rows = json.loads(proc.stdout)
    return {row["name"]: row["value"] for row in rows if row.get("name") in VAR_NAMES}


def write_repo_var(gh_bin: str, repo: str, name: str, value: str) -> None:
    subprocess.run(
        [gh_bin, "variable", "set", name, "--repo", repo, "--body", value],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=25,
        check=True,
    )


def load_state(path: Path) -> dict:
    if not path.is_file():
        return {}
    try:
        state = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return state if isinstance(state, dict) else {}


def recovery_streak(state: dict) -> int:
    """The saved Boat recovery streak, or 0 when the state file doesn't hold one as saved: a streak that
    can't be read restarts the hysteresis, it never stops the controller."""
    streak = state.get("boat_recovery_streak", 0)
    return streak if isinstance(streak, int) and not isinstance(streak, bool) and streak >= 0 else 0


def save_state(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def install_launchd(args: argparse.Namespace) -> int:
    if sys.platform != "darwin":
        print("install-launchd is only supported on macOS", file=sys.stderr)
        return 1
    LAUNCHD_SCRIPT_DIR.mkdir(parents=True, exist_ok=True)
    LAUNCHD_LOG_DIR.mkdir(parents=True, exist_ok=True)
    installed_script = LAUNCHD_SCRIPT_DIR / "runner_failover.py"
    shutil.copy2(Path(__file__).resolve(), installed_script)
    installed_script.chmod(0o755)

    gh_bin = find_bin("gh", (Path.home() / ".local/bin/gh", Path("/opt/homebrew/bin/gh"), Path("/usr/local/bin/gh")))
    boat_bin = find_bin("boat", (Path.home() / ".local/bin/boat",))
    extra_dirs = []
    for p in (Path(gh_bin).parent, Path(boat_bin).parent, Path("/opt/homebrew/bin"), Path("/usr/local/bin"), Path("/usr/bin"), Path("/bin")):
        s = str(p)
        if s not in extra_dirs:
            extra_dirs.append(s)

    plist_path = Path.home() / "Library" / "LaunchAgents" / f"{LAUNCHD_LABEL}.plist"
    plist_path.parent.mkdir(parents=True, exist_ok=True)
    plist = {
        "Label": LAUNCHD_LABEL,
        "ProgramArguments": [
            sys.executable,
            "-I",
            str(installed_script),
            "sync",
            "--repo",
            args.repo,
            "--policy",
            args.policy,
            "--min-day-headroom",
            str(args.min_day_headroom),
            "--hysteresis",
            str(args.hysteresis),
            "--state-file",
            str(args.state_file),
        ],
        "StartInterval": int(args.interval),
        "RunAtLoad": True,
        "EnvironmentVariables": {
            "PATH": ":".join(extra_dirs),
            "HOME": str(Path.home()),
        },
        "StandardOutPath": str(LAUNCHD_LOG_DIR / "launchd.out.log"),
        "StandardErrorPath": str(LAUNCHD_LOG_DIR / "launchd.err.log"),
    }
    with plist_path.open("wb") as fh:
        plistlib.dump(plist, fh)

    uid = str(os.getuid())
    subprocess.run(["launchctl", "bootout", f"gui/{uid}/{LAUNCHD_LABEL}"], check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run(["launchctl", "bootstrap", f"gui/{uid}", str(plist_path)], check=True)
    subprocess.run(["launchctl", "kickstart", "-k", f"gui/{uid}/{LAUNCHD_LABEL}"], check=False)
    print(f"LAUNCHD_INSTALLED label={LAUNCHD_LABEL} plist={plist_path} script={installed_script} interval={args.interval}s")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Two-way Boat <-> Steam Machine runner failover controller.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    for name in ("status", "sync"):
        p = sub.add_parser(name)
        p.add_argument("--repo", default=DEFAULT_REPO)
        p.add_argument("--policy", default="steam_small_boat_heavy", choices=("steam_small_boat_heavy", "boat_primary", "steam_all"))
        p.add_argument("--min-day-headroom", type=int, default=10)
        p.add_argument("--hysteresis", type=int, default=2)
        p.add_argument("--state-file", type=Path, default=DEFAULT_STATE_FILE)
        if name == "sync":
            p.add_argument("--dry-run", action="store_true")

    inst = sub.add_parser("install-launchd")
    inst.add_argument("--repo", default=DEFAULT_REPO)
    inst.add_argument("--policy", default="steam_small_boat_heavy", choices=("steam_small_boat_heavy", "boat_primary", "steam_all"))
    inst.add_argument("--min-day-headroom", type=int, default=10)
    inst.add_argument("--hysteresis", type=int, default=2)
    inst.add_argument("--interval", type=int, default=120)
    inst.add_argument("--state-file", type=Path, default=DEFAULT_STATE_FILE)

    args = parser.parse_args(argv)
    if args.cmd == "install-launchd":
        return install_launchd(args)

    gh_bin = find_bin("gh", (Path.home() / ".local/bin/gh", Path("/opt/homebrew/bin/gh"), Path("/usr/local/bin/gh")))
    boat_bin = find_bin("boat", (Path.home() / ".local/bin/boat",))

    boat_ok, boat_why = probe_boat(boat_bin, min_day_headroom=args.min_day_headroom)
    steam_online, steam_idle, steam_heavy_online, steam_why = probe_steam(gh_bin, args.repo)
    current = read_repo_vars(gh_bin, args.repo)
    state = load_state(args.state_file)
    prev_streak = recovery_streak(state)

    desired, next_streak, decision = decide_targets(
        boat_ok,
        steam_online,
        current,
        prev_streak,
        policy=args.policy,
        recovery_hysteresis=args.hysteresis,
        steam_heavy_online=steam_heavy_online,
    )
    changes = {k: v for k, v in desired.items() if current.get(k) != v}
    now = dt.datetime.now(dt.timezone.utc).isoformat()

    report = {
        "at": now,
        "repo": args.repo,
        "policy": args.policy,
        "boat_ok": boat_ok,
        "boat_why": boat_why,
        "steam_online": steam_online,
        "steam_heavy_online": steam_heavy_online,
        "steam_idle": steam_idle,
        "steam_why": steam_why,
        "boat_recovery_streak": next_streak,
        "decision": decision,
        "current": current,
        "desired": desired,
        "changes": changes,
    }

    if args.cmd == "sync" and not args.dry_run:
        for k, v in changes.items():
            write_repo_var(gh_bin, args.repo, k, v)
        save_state(args.state_file, {"at": now, "boat_recovery_streak": next_streak, "last_decision": decision, "desired": desired})
        report["applied"] = True
    else:
        report["applied"] = False

    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
