"""Cut a release candidate, or sync public staging: the one way core's code reaches unbrowse-ai/unbrowse (UNB-307).

Lewis, 27 Nov 2026: "make cutting a release candidate for unbrowse run the 1k benchmark", the bench in core ("Core,
same source"), and "it should go through a cleaning phase before going public to ensure no secrets or hidden
information is shared".

    python3 -I .github/scripts/cut_rc.py rc X.Y [--sha REV] [--dry-run]
        Cuts release/X.Y at an approved staging commit (default: the core remote's staging tip). Builds the public tree
        of that commit (core's tree less .github/public-tree-exclude, with public's own .github/public-tree-keep files
        as public staging holds them) as ONE commit on top of public staging, with no core history; runs the cleaning
        phase (public_clean.py) on exactly that commit and its message; and only on PUBLIC_CLEAN_OK pushes core
        release/X.Y (gate-1k.yml fires on it: the bench on the top 1,000 sites) and then public release/X.Y. Prints
            RC_CUT core=release/X.Y@<sha> public=release/X.Y@<commit> src=<digest> tree=<tree>
        --dry-run builds and cleans and pushes nothing: RC_CUT_DRY ...
    python3 -I .github/scripts/cut_rc.py sync [--sha REV] [--dry-run] [--no-pr]
        The same build and clean for an ordinary staging sync: the commit goes to public's sync/core-staging branch and
        one pull request from it into public staging, opened or updated (public-sync.yml runs this on every push to
        staging). Prints PUBLIC_SYNC_OK / PUBLIC_SYNC_DRY / PUBLIC_SYNC_NONE.

Nothing is pushed before the clean passes, and a refusal pushes nothing: CUT_REFUSED. It never pushes public main and
never tags (release.mjs record does that, after the promotion gate). Remotes: --core-remote (default origin) and
--public (default $PUBLIC_REMOTE or git@github.com:unbrowse-ai/unbrowse.git)."""
from __future__ import annotations

import argparse
import importlib.util
import os
import pathlib
import re
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent


def _load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


public_clean = _load("public_clean")
source_digest = _load("source_digest")

PUBLIC = "git@github.com:unbrowse-ai/unbrowse.git"
SYNC_BRANCH = "sync/core-staging"
BASE_REF = "refs/public-cut/base"
IDENT = ["-c", "user.name=unbrowse-sync", "-c", "user.email=unbrowse-sync@users.noreply.github.com"]


class Refused(Exception):
    pass


def git(repo, *args, data=None, env=None):
    r = subprocess.run(["git", *args], cwd=repo, input=data, capture_output=True, env=env)
    if r.returncode:
        raise Refused(f"git {' '.join(args[:3])}: {(r.stderr or r.stdout).decode(errors='replace').strip()[-300:]}")
    return r.stdout.decode().strip()


def remote_has(repo, remote, branch):
    out = git(repo, "ls-remote", "--heads", remote, f"refs/heads/{branch}")
    return bool(out.strip())


def blob_text(repo, rev, path):
    r = subprocess.run(["git", "show", f"{rev}:{path}"], cwd=repo, capture_output=True)
    return r.stdout.decode("utf-8", "replace") if r.returncode == 0 else None


def public_commit(repo, sha, base, message):
    """One commit on `base` whose tree is sha's public tree: sha's files less the excluded, public's kept ones as base
    holds them. Returns (commit, tree)."""
    exclude = public_clean.listed(blob_text(repo, sha, public_clean.EXCLUDE) or "")
    keep = public_clean.listed(blob_text(repo, sha, ".github/public-tree-keep") or "")
    mine = [e for e in public_clean.entries(repo, sha) if not public_clean.under(e[3], exclude)
            and not public_clean.under(e[3], keep)]
    theirs = [e for e in public_clean.entries(repo, base) if public_clean.under(e[3], keep)] if base else []
    with tempfile.TemporaryDirectory() as tmp:
        env = {**os.environ, "GIT_INDEX_FILE": os.path.join(tmp, "index")}
        info = "".join(f"{mode} {oid}\t{path}\n" for mode, kind, oid, path in mine + theirs)
        git(repo, "update-index", "--add", "--index-info", data=info.encode(), env=env)
        tree = git(repo, "write-tree", env=env)
    commit = git(repo, *IDENT, "commit-tree", tree, *(["-p", base] if base else []), "-m", message)
    return commit, tree


def synced_from(repo, base):
    """The core commit the public base was last made from, read from its message, if this command made it."""
    if not base:
        return None
    m = re.search(r"unbrowse-core (?:staging )?([0-9a-f]{7,40})\b", git(repo, "log", "-1", "--format=%B", base))
    if not m:
        return None
    r = subprocess.run(["git", "rev-parse", "--verify", "--quiet", f"{m.group(1)}^{{commit}}"], cwd=repo,
                       capture_output=True, text=True)
    return r.stdout.strip() or None


def changes(repo, sha, since):
    """The subjects of the core changes this brings (they go public in the body, so the clean reads them)."""
    rng = f"{since}..{sha}" if since else sha
    subjects = git(repo, "log", "--no-merges", "--format=%s", "-n", "200", rng).splitlines()
    return subjects


def body_of(repo, sha, commit, base, digest, subjects, what):
    lines = [f"unbrowse-core `{sha}` as the public tree ({what}): every file core tracks less "
             "`.github/public-tree-exclude`, public's own (`.github/public-tree-keep`) as they are. One commit, no core "
             "history. Made by `.github/scripts/cut_rc.py`, and cleaned first by `.github/scripts/public_clean.py` "
             "(secrets, captured sessions, hidden and private information).", "",
             f"Source digest (unbrowse-node, unbrowse-browser, unbrowse-sdk): `{digest}`.", ""]
    if base:
        diff = git(repo, "diff-tree", "-r", "--no-renames", "--name-status", base, commit).splitlines()
        lines += [f"{len(diff)} files change: {sum(l[:1] == 'A' for l in diff)} added, "
                  f"{sum(l[:1] == 'M' for l in diff)} changed, {sum(l[:1] == 'D' for l in diff)} removed.", ""]
    lines += ["## Changes", ""] + ([f"- {s}" for s in subjects] or ["None listed."])
    return "\n".join(lines) + "\n"


def cut(args, out=print):
    repo = args.repo
    core, public = args.core_remote, args.public
    what = f"release/{args.version}" if args.cmd == "rc" else "staging sync"
    if args.cmd == "rc" and not re.fullmatch(r"\d+\.\d+", args.version or ""):
        raise Refused(f"rc takes a version X.Y, not {args.version!r}")
    if not args.no_fetch:
        git(repo, "fetch", "-q", "--no-tags", core, f"+refs/heads/staging:refs/remotes/{core_name(core)}/staging")
    staging = git(repo, "rev-parse", f"refs/remotes/{core_name(core)}/staging")
    sha = git(repo, "rev-parse", f"{args.sha or staging}^{{commit}}")
    if subprocess.run(["git", "merge-base", "--is-ancestor", sha, staging], cwd=repo).returncode:
        raise Refused(f"{sha[:12]} is not on {core}'s staging: a release candidate is cut from an approved staging commit")
    branch = f"release/{args.version}" if args.cmd == "rc" else SYNC_BRANCH
    if args.cmd == "rc":
        for name, remote in (("core", core), ("public", public)):
            if remote_has(repo, remote, branch):
                raise Refused(f"{name} already has {branch}: a release line is cut once (fix it with a fix: pull request)")
    have_base = remote_has(repo, public, args.public_base)
    if have_base:
        git(repo, "fetch", "-q", "--no-tags", public, f"+refs/heads/{args.public_base}:{BASE_REF}")
    base = git(repo, "rev-parse", BASE_REF) if have_base else None
    digest = source_digest.of(sha, cwd=repo)
    subjects = changes(repo, sha, synced_from(repo, base))
    if args.cmd == "rc":
        message = (f"release {args.version}: unbrowse-core {sha[:12]}, the public tree\n\n"
                   f"From unbrowse-core staging {sha}, less .github/public-tree-exclude. Source digest {digest}.")
    else:
        message = (f"feat: sync unbrowse-core staging {sha[:9]}\n\n"
                   f"From unbrowse-core staging {sha}, less .github/public-tree-exclude. Source digest {digest}.")
    commit, tree = public_commit(repo, sha, base, message)
    body = body_of(repo, sha, commit, base, digest, subjects, what)
    title = message.splitlines()[0]
    names = blob_text(repo, sha, public_clean.NAMES) or ""
    rep = public_clean.clean(repo, commit, texts={"(commit message)": message, "(pull request title and body)":
                                                  f"{title}\n\n{body}"}, names_text=names or None)
    lines = rep.lines()
    for line in lines:
        out(line)
    if args.record:
        pathlib.Path(args.record).write_text("\n".join(lines) + "\n")
    if rep.findings:
        raise Refused(f"the cleaning phase found {len(rep.findings)}: nothing was pushed")
    if source_digest.of(commit, cwd=repo) != digest:
        raise Refused("the public tree's node, browser or SDKs differ from core's, so core's bench verdict would not "
                      "stand for it: nothing was pushed")
    if args.cmd == "sync" and base and git(repo, "rev-parse", f"{base}^{{tree}}") == tree:
        out(f"PUBLIC_SYNC_NONE public {args.public_base} already holds core {sha[:9]}'s public tree")
        return 0
    marker = (f"core={branch}@{sha[:12]} public={branch}@{commit[:12]} src={digest} tree={tree}"
              if args.cmd == "rc" else f"{public}#{branch}@{commit[:12]} core={sha[:12]} src={digest} tree={tree}")
    if args.dry_run:
        out(("RC_CUT_DRY " if args.cmd == "rc" else "PUBLIC_SYNC_DRY ") + marker + " (nothing pushed)")
        return 0
    if args.cmd == "rc":
        # Absent on both before (checked above); the lease makes a race refuse rather than move a branch someone made.
        git(repo, "push", "-q", f"--force-with-lease=refs/heads/{branch}:", core, f"{sha}:refs/heads/{branch}")
        git(repo, "push", "-q", f"--force-with-lease=refs/heads/{branch}:", public, f"{commit}:refs/heads/{branch}")
        out(f"RC_CUT {marker}")
        out(f"core's Gate 1k runs on {branch} now (gate-1k.yml); public's tag waits for its verdict (gate-1k-src-{digest})")
        return 0
    git(repo, "push", "-q", "--force", public, f"{commit}:refs/heads/{branch}")
    pr = open_pr(args, title, body) if not args.no_pr else "(no pull request asked)"
    out(f"PUBLIC_SYNC_OK {marker} pr={pr}")
    return 0


def core_name(remote):
    return re.sub(r"[^A-Za-z0-9_.-]", "_", remote) if ("/" in remote or ":" in remote) else remote


def open_pr(args, title, body):
    """Open, or update, the one sync pull request into public staging."""
    repo = args.public_repo
    with tempfile.NamedTemporaryFile("w", suffix=".md", delete=False) as f:
        f.write(body)
    try:
        found = subprocess.run(["gh", "pr", "list", "--repo", repo, "--head", SYNC_BRANCH, "--base", args.public_base,
                                "--state", "open", "--json", "number", "--jq", ".[0].number // empty"],
                               capture_output=True, text=True, check=True).stdout.strip()
        if found:
            subprocess.run(["gh", "pr", "edit", found, "--repo", repo, "--title", title, "--body-file", f.name],
                           check=True, capture_output=True)
            return f"{repo}#{found}"
        url = subprocess.run(["gh", "pr", "create", "--repo", repo, "--base", args.public_base, "--head", SYNC_BRANCH,
                              "--title", title, "--body-file", f.name], check=True, capture_output=True,
                             text=True).stdout.strip()
        return url
    finally:
        os.unlink(f.name)


def main(argv=None, out=print):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("rc", "sync"):
        s = sub.add_parser(name)
        if name == "rc":
            s.add_argument("version", help="X.Y: the release line to cut")
        s.add_argument("--sha", help="the approved staging commit (default: the core remote's staging tip)")
        s.add_argument("--dry-run", action="store_true", help="build and clean, push nothing")
        s.add_argument("--repo", default=".", help="core's checkout")
        s.add_argument("--core-remote", default="origin")
        s.add_argument("--public", default=os.environ.get("PUBLIC_REMOTE") or PUBLIC)
        s.add_argument("--public-repo", default="unbrowse-ai/unbrowse", help="for the pull request")
        s.add_argument("--public-base", default="staging")
        s.add_argument("--record", help="write the clean's report, ending in its marker, here")
        s.add_argument("--no-fetch", action="store_true", help="use the core remote's staging as already fetched (CI)")
        if name == "sync":
            s.add_argument("--no-pr", action="store_true")
    args = ap.parse_args(argv)
    try:
        return cut(args, out)
    except Refused as e:
        out(f"CUT_REFUSED {e}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
