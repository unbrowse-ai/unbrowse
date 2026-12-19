"""No secret in the tracked tree: gitleaks over every file git tracks, with .gitleaks.toml's rules.

    python3 -I .github/scripts/secret_scan.py [--root DIR]      SECRET_SCAN_OK / SECRET_SCAN_FAIL (exit 1)

Why (5 Dec 2026, UNB-383): this repository is private, but its tree goes to the public unbrowse-ai/unbrowse, into CI
artifacts and to anyone given read access. A key, a session or a home folder committed here is one sync from public.

Only tracked files are scanned (copied to a scratch folder first), so build output and a checkout's own untracked files
never fail it. A known-fake value a test needs is allowed in .github/secret-scan-allowlist, one line each:

    <path>:<rule>:<fingerprint><TAB><why it is not a secret>

where <fingerprint> is the first 12 hex of the sha256 of the value; the value itself is never written down, and a
finding prints only its path, line, rule and fingerprint. gitleaks is pinned (version and sha256); GITLEAKS names a
binary to use instead."""
import argparse
import hashlib
import io
import json
import os
import pathlib
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
ALLOWLIST = ".github/secret-scan-allowlist"
CONFIG = ".gitleaks.toml"
VERSION = "8.30.1"
SHA256 = {
    ("Linux", "x86_64"): ("linux_x64", "551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb"),
    ("Linux", "aarch64"): ("linux_arm64", "e4a487ee7ccd7d3a7f7ec08657610aa3606637dab924210b3aee62570fb4b080"),
    ("Darwin", "arm64"): ("darwin_arm64", "b40ab0ae55c505963e365f271a8d3846efbc170aa17f2607f13df610a9aeb6a5"),
    ("Darwin", "x86_64"): ("darwin_x64", "dfe101a4db2255fc85120ac7f3d25e4342c3c20cf749f2c20a18081af1952709"),
}


def _is_pinned(binary):
    """Whether this binary reports the pinned gitleaks version."""
    try:
        out = subprocess.run([binary, "version"], capture_output=True, text=True).stdout.strip()
    except OSError:
        return False
    return out.lstrip("v") == VERSION


def gitleaks():
    """A gitleaks binary of the pinned version: GITLEAKS, else one on PATH at VERSION, else the pinned download."""
    if os.environ.get("GITLEAKS"):
        return os.environ["GITLEAKS"]
    found = shutil.which("gitleaks")
    if found and _is_pinned(found):
        return found
    plat, digest = SHA256[(platform.system(), platform.machine())]
    cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME", pathlib.Path.home() / ".cache")) / "unbrowse-gitleaks" / VERSION
    binary = cache / "gitleaks"
    if binary.is_file() and _is_pinned(str(binary)):
        return str(binary)
    url = f"https://github.com/gitleaks/gitleaks/releases/download/v{VERSION}/gitleaks_{VERSION}_{plat}.tar.gz"
    data = urllib.request.urlopen(url, timeout=120).read()
    if hashlib.sha256(data).hexdigest() != digest:
        sys.exit(f"SECRET_SCAN_FAIL the gitleaks download from {url} does not match its pinned sha256")
    cache.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        member = tar.getmember("gitleaks")
        binary.write_bytes(tar.extractfile(member).read())
    binary.chmod(0o755)
    return str(binary)


def fingerprint(value):
    return hashlib.sha256(value.encode()).hexdigest()[:12]


def allowed(root):
    """{"path:rule:fingerprint": why}; a line without a reason of 10 characters or more is refused, not allowed."""
    path = root / ALLOWLIST
    rows, bad = {}, []
    if path.is_file():
        for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if not line.strip() or line.startswith("#"):
                continue
            key, _, why = line.partition("\t")
            if len(why.strip()) < 10 or key.count(":") < 2:
                bad.append(f"{ALLOWLIST}:{n}: needs `path:rule:fingerprint<TAB>why` with a reason")
            else:
                rows[key.strip()] = why.strip()
    return rows, bad


def tracked(root):
    out = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    return [n for n in out.decode().split("\0") if n]


def findings(root, binary):
    """Every finding of gitleaks in root's tracked files, as (path, line, rule, fingerprint)."""
    with tempfile.TemporaryDirectory() as tmp:
        copy = pathlib.Path(tmp) / "tree"
        for name in tracked(root):
            src = root / name
            dst = copy / name
            dst.parent.mkdir(parents=True, exist_ok=True)
            if src.is_symlink():
                # Git stores only the link target string in a symlink blob; never dereference into untracked files.
                target = os.readlink(src).encode("utf-8", errors="surrogateescape")
                dst.write_bytes(target + b"\n")
            elif src.is_file():
                shutil.copyfile(src, dst)
        report = pathlib.Path(tmp) / "report.json"
        r = subprocess.run([binary, "dir", str(copy), "--config", str(root / CONFIG), "--no-banner", "--log-level", "error",
                            "--report-format", "json", "--report-path", str(report), "--exit-code", "0"],
                           capture_output=True, text=True)
        if r.returncode != 0 or not report.is_file():
            sys.exit(f"SECRET_SCAN_FAIL gitleaks did not run: {r.stderr.strip()[-500:]}")
        rows = json.loads(report.read_text() or "[]")
    out = []
    for f in rows:
        path = str(pathlib.Path(f["File"]).relative_to(copy))
        out.append((path, f["StartLine"], f["RuleID"], fingerprint(f["Secret"])))
    return sorted(set(out))


def scan(root, binary):
    """(lines to print, ok)."""
    allow, bad = allowed(root)
    found = findings(root, binary)
    left = [f for f in found if f"{f[0]}:{f[2]}:{f[3]}" not in allow]
    used = {f"{f[0]}:{f[2]}:{f[3]}" for f in found}
    stale = [k for k in allow if k not in used]
    lines = [f"{p}:{line}: {rule} (fingerprint {fp}): a secret's shape in a tracked file" for p, line, rule, fp in left]
    lines += bad
    lines += [f"{ALLOWLIST}: {k} matches nothing now; remove the line" for k in stale]
    return lines, not left and not bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=str(ROOT))
    root = pathlib.Path(ap.parse_args().root).resolve()
    lines, ok = scan(root, gitleaks())
    for line in lines:
        print(line)
    if ok:
        print(f"SECRET_SCAN_OK {len(tracked(root))} tracked files, gitleaks {VERSION}, {ALLOWLIST} honoured")
    else:
        print("SECRET_SCAN_FAIL move the value to an environment variable or the vault; a value that is a made-up test "
              f"value goes in {ALLOWLIST} with its reason")
        sys.exit(1)


if __name__ == "__main__":
    main()
