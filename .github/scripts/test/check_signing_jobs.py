"""The signing keys sit in jobs of their own (ci.yml's `papers` job runs this; external security review round 3,
2026-11-04).

- release.yml has no trigger a pull request can fire.
- Every job, in any workflow, that names a signing key runs in the `release` environment, except the targets quorum
  co-signer which runs in `targets-cosign`; signing jobs install nothing and build nothing (no action
  but checkout and the artifact actions; no `npm install`/`npm ci`/`pip install`/`setup-*`, no `cargo build`/`zig build`;
  no script but the signing scripts), and only release.yml and updates.yml have such jobs.
- A secret is named however it is written: GitHub reads `secrets.unbrowse_release_key` as `UNBROWSE_RELEASE_KEY`, so
  names are compared case-folded. The Mac signing and notary secrets are signing keys too.
- In release.yml and updates.yml, every secret a job reads makes it a signing job: a secret added there under a new
  name is held to the same rules without this list growing.

- Every job that can mint an OIDC token (`id-token: write`, its own or the workflow's) carries a ref check in its `if`.

    python3 .github/scripts/test/check_signing_jobs.py [workflows folder]
"""

import pathlib
import re
import sys

import yaml

KEYS = ("UNBROWSE_RELEASE_KEY", "UNBROWSE_TARGETS_KEY", "UNBROWSE_TARGETS_KEY_2", "UNBROWSE_TIMESTAMP_KEY")
# The Developer ID certificate and the notary login: they sign and notarize what Macs run.
MAC_KEYS = ("MACOS_CERTIFICATE", "MACOS_CERTIFICATE_PASSWORD", "APPLE_ID", "APPLE_TEAM_ID", "APPLE_APP_PASSWORD")
SIGNING = frozenset(KEYS + MAC_KEYS)
# `secrets.NAME`, in any case: GitHub's secret names are case-insensitive.
SECRET_REF = re.compile(r"\bsecrets\s*\.\s*([A-Za-z_][A-Za-z0-9_]*)", re.IGNORECASE)
# Building runs the build's dependencies' code (build scripts, macros, plugins): never beside a key.
BUILDS = re.compile(r"\b(cargo\s+(build|run|test|check|clippy)|zig\s+build|(npm|bun|pnpm|yarn)\s+run|go\s+(build|run|generate)|xcodebuild|swift\s+build|gradle|mvn)\b")
ALLOWED_ACTIONS = ("actions/checkout@", "actions/download-artifact@", "actions/upload-artifact@")
INSTALLS = re.compile(r"\b(npm\s+(install|ci|i|exec)\b|npx\b|bunx\b|bun\s+(install|x)\b|pnpm\s+(install|dlx)\b|yarn(\s+install)?\b|pip3?\s+install|pipx\b|uvx?\b|python3?\s+-m\s+pip|cargo\s+install|apt(-get)?\s+install|brew\s+install|make\b|curl\b|wget\b)")
SIGNERS = {"release.yml", "updates.yml"}
# A ref check: the job's `if` names the ref the run is for, or reads the version job's verdict on it (release-version.sh
# refuses any ref that doesn't release).
REF_CHECK = re.compile(r"\bgithub\s*\.\s*ref(_name)?\b|\bneeds\s*\.\s*version\s*\.\s*outputs\s*\.\s*(version|channel|sha)\b")
# A signing job runs the signing scripts, which use Node's built-in crypto and the system's tar, and nothing else from
# the repository: a packing script runs package managers.
# The interpreter is a word of its own or the last component of a path (`env /usr/bin/python3`): `unbrowse-node <path>` names a file, not `node` running one.
SCRIPTS = re.compile(r"(?<![\w.-])(?:[\w.-]+/)*(sh|bash|zsh|python3?|node|ruby|perl|php|deno|bun|pwsh|powershell)\s+(?:(?:-I|run)\s+)?(\S+)")
# A program run by its path (`./x`, `scripts/x.sh`) is a script too: a path where a command starts (a line's start, after
# `;`, `&`, `|`, `(`, `then`, `do` or `exec`), not one handed to a command as an argument.
RUN_BY_PATH = re.compile(r"(?:^|[;&|(]|\b(?:then|do|exec)\b)[ \t]*(\.{0,2}/?[\w.-]+/[\w./-]+)", re.MULTILINE)
# Ways to hand a job every secret without naming one: no job, in any workflow, may use them.
ALL_SECRETS = re.compile(r"toJSON\(\s*secrets\s*\)|secrets\s*\[|secrets:\s*inherit")
SIGNING_SCRIPTS = (
    ".github/scripts/sign-manifest.mjs",
    ".github/scripts/sign-artifact-manifest.mjs",
    ".github/scripts/updates.mjs",
    ".github/scripts/verify-artifact-manifest.mjs",
    ".github/scripts/artifact-hashes.py",
    # Stdlib-only R2 OIDC artifact handoff (replaces GitHub Actions artifact storage).
    ".github/scripts/ci_artifact.py",
    # Seals the Mac app with codesign, hdiutil and ditto: the system's tools only.
    ".github/scripts/package-macos.sh",
    # `python3 - <<'PY'`: code written in the workflow itself.
    "-",
)


def secrets_in(text: str) -> set[str]:
    """The secrets `text` reads, by their case-folded names (the token GitHub gives every job is not one)."""
    return {name.upper() for name in SECRET_REF.findall(text)} - {"GITHUB_TOKEN"}


def signing_secrets(text: str, workflow: str) -> set[str]:
    """The secrets in `text` held to the signing rules: the signing keys anywhere, and any secret in a signing workflow."""
    names = secrets_in(text)
    return names if workflow in SIGNERS else names & SIGNING


PUBLISH_CMDS = re.compile(r"\b(npm\s+publish|twine\s+upload|gh\s+release)\b|pypi-publish|actions/attest")


def is_ci_artifact_oidc_only(job: dict, workflow: str, workflow_permissions) -> bool:
    """A non-signing workflow job that mints OIDC strictly for R2 ci_artifact.py (or delegates to gate-bank.yml)
    and runs no package/release publish command."""
    if workflow in SIGNERS:
        return False
    permissions = job["permissions"] if "permissions" in job else workflow_permissions
    if permissions == "write-all":
        return False
    text = yaml.safe_dump(job)
    if PUBLISH_CMDS.search(text):
        return False
    uses = str(job.get("uses") or "")
    return ".github/scripts/ci_artifact.py" in text or uses == "./.github/workflows/gate-bank.yml"


def can_mint_oidc(job: dict, workflow_permissions) -> bool:
    """Whether the job can ask GitHub for an OIDC token (npm's trusted publishing): its own permissions, else the workflow's."""
    permissions = job["permissions"] if "permissions" in job else workflow_permissions
    if permissions == "write-all":
        return True
    return isinstance(permissions, dict) and permissions.get("id-token") == "write"


def _split_top_level(expr: str, op: str) -> list[str]:
    """Split a GitHub Actions expression on top-level `op` (`||` or `&&`), respecting parentheses and single quotes."""
    parts, buf, depth, i = [], [], 0, 0
    in_sq = False
    n = len(op)
    while i < len(expr):
        ch = expr[i]
        if ch == "'":
            in_sq = not in_sq
            buf.append(ch)
            i += 1
        elif not in_sq and ch == "(":
            depth += 1
            buf.append(ch)
            i += 1
        elif not in_sq and ch == ")":
            depth = max(0, depth - 1)
            buf.append(ch)
            i += 1
        elif not in_sq and depth == 0 and expr[i:i + n] == op:
            parts.append("".join(buf))
            buf = []
            i += n
        else:
            buf.append(ch)
            i += 1
    parts.append("".join(buf))
    return parts


def _strip_outer_parens(expr: str) -> str:
    s = expr.strip()
    while s.startswith("(") and s.endswith(")"):
        depth, in_sq, wraps_all = 0, False, True
        for idx, ch in enumerate(s):
            if ch == "'":
                in_sq = not in_sq
            elif not in_sq and ch == "(":
                depth += 1
            elif not in_sq and ch == ")":
                depth -= 1
                if depth == 0 and idx < len(s) - 1:
                    wraps_all = False
                    break
        if wraps_all and depth == 0:
            s = s[1:-1].strip()
        else:
            break
    return s


def _expr_has_ref_check(expr: str) -> bool:
    s = _strip_outer_parens(expr)
    if not s:
        return False
    or_parts = _split_top_level(s, "||")
    if len(or_parts) > 1:
        return all(_expr_has_ref_check(p) for p in or_parts)
    and_parts = _split_top_level(s, "&&")
    if len(and_parts) > 1:
        return any(_expr_has_ref_check(p) for p in and_parts)
    return bool(REF_CHECK.search(s))


def has_ref_check(job: dict) -> bool:
    """Every way the job's `if` can be true names the ref, or the version job's verdict on it."""
    condition = job.get("if")
    if not isinstance(condition, str):
        return False
    s = condition.strip()
    if s.startswith("${{") and s.endswith("}}"):
        s = s[3:-2].strip()
    return _expr_has_ref_check(s)


def names_a_key(text: str) -> bool:
    upper = text.upper()
    return any(k in upper for k in SIGNING)


def problems(folder: pathlib.Path) -> list[str]:
    bad = []
    release = yaml.safe_load((folder / "release.yml").read_text())
    on = release.get(True, release.get("on"))
    if any(t in ("pull_request", "pull_request_target") for t in on):
        bad.append("release.yml runs for a pull request: it holds the signing keys")
    for wf in sorted([*folder.glob("*.yml"), *folder.glob("*.yaml")]):
        raw = wf.read_text()
        if ALL_SECRETS.search(raw):
            bad.append(f"{wf.name} hands a job every secret ({ALL_SECRETS.search(raw).group(0)}): a signing key goes only where it is named")
        doc = yaml.safe_load(raw) or {}
        # A key in the workflow's own env reaches every job of it.
        workflow_env = yaml.safe_dump(doc.get("env") or {})
        if signing_secrets(workflow_env, wf.name) or names_a_key(workflow_env):
            bad.append(f"{wf.name} names a signing key in the workflow's env, which every job reads")
        for name, job in (doc.get("jobs") or {}).items():
            # A job that can publish by OIDC publishes as this workflow, as a signing job signs as it: a run for a
            # ref that doesn't release must never reach it (the `release` environment's branch rule is a second lock).
            if can_mint_oidc(job, doc.get("permissions")) and not has_ref_check(job) and not is_ci_artifact_oidc_only(job, wf.name, doc.get("permissions")):
                bad.append(f"{wf.name}: job {name} can publish by OIDC with no ref check: its `if` must name the ref or read the version job's verdict on it")
            text = yaml.safe_dump(job)
            held = signing_secrets(text, wf.name)
            if not held and not names_a_key(text):
                continue
            where = f"{wf.name}: job {name}"
            if job.get("uses"):
                bad.append(f"{where} hands a signing key to another workflow ({job['uses']})")
            job_env = yaml.safe_dump(job.get("env") or {})
            if signing_secrets(job_env, wf.name) or names_a_key(job_env):
                bad.append(f"{where} names a signing key in the job's env, which every step reads: name it on the signing step")
            if wf.name not in SIGNERS:
                bad.append(f"{where} names a signing key: only the release and update metadata jobs may")
            contains_cosign_key = "UNBROWSE_TARGETS_KEY_2" in held
            expected_environment = "targets-cosign" if contains_cosign_key else "release"
            if job.get("environment") != expected_environment:
                bad.append(f"{where} reads a signing key outside the {expected_environment} environment")
            if contains_cosign_key and held & {"UNBROWSE_RELEASE_KEY", "UNBROWSE_TARGETS_KEY", *MAC_KEYS}:
                bad.append(f"{where} exposes a key 1, the release key or a Mac key in the co-signing environment")
            for step in job.get("steps", []):
                uses = step.get("uses")
                if uses and not uses.startswith(ALLOWED_ACTIONS):
                    bad.append(f"{where} uses {uses} beside a signing key")
                run = step.get("run", "")
                if run and INSTALLS.search(run):
                    bad.append(f"{where} installs something beside a signing key: {INSTALLS.search(run).group(0)}")
                if run and BUILDS.search(run):
                    bad.append(f"{where} builds beside a signing key: {BUILDS.search(run).group(0)}")
                for _, script in SCRIPTS.findall(run or ""):
                    if script not in SIGNING_SCRIPTS:
                        bad.append(f"{where} runs {script} beside a signing key")
                for script in RUN_BY_PATH.findall(run or ""):
                    if script not in SIGNING_SCRIPTS and not script.startswith(("dist/", "updates/", "built/", "$")) and not re.search(r"\.(tgz|json|sig|rs)$", script):
                        bad.append(f"{where} runs {script} beside a signing key")
    return bad


if __name__ == "__main__":
    folder = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".github/workflows")
    found = problems(folder)
    for p in found:
        print(p, file=sys.stderr)
    if found:
        sys.exit(1)
    print("SIGNING_KEYS_IN_JOBS_OF_THEIR_OWN")
