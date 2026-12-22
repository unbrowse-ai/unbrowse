"""The public tree: what unbrowse-ai/unbrowse gets of this repository, and the one way it is made.

    python3 -I .github/scripts/public_tree.py check            what would go public, checked; exit 1 on a problem
    python3 -I .github/scripts/public_tree.py trailers [--source SHA --since SHA --dest DIR --include-ledger --out FILE]
                                                               harvest external contributor attribution trailers
    python3 -I .github/scripts/public_tree.py sync --dest DIR [--report FILE --source SHA --since SHA
        --trailers-file FILE --include-ledger --commit-per-contributor --commit-title TITLE]
                                                               make a checkout of the public repo hold that tree

The public tree is every file git tracks here, less the paths in `.github/public-tree-exclude` (the contracts' sources
since UNB-158; the internal ledgers and the agents' and CI's process docs since 27 Nov 2026). A sync leaves the public
repository's own files alone (`.github/public-tree-keep`) and replaces the rest. `public-sync.yml` runs it on every push
to staging and opens the pull request into the public staging.

Before anything is copied, the tree is checked: no file names a client, a person's home folder or the owner's account
(23 Nov 2026), no file links to a path the tree leaves out (a link that would 404 in public), and
`.github/public-attributions.json` (when present) passes schema, canonical-identity and forbidden checks."""
import argparse
import json
import os
import pathlib
import posixpath
import re
import shutil
import subprocess
import sys
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parents[2]
EXCLUDE = ".github/public-tree-exclude"
KEEP = ".github/public-tree-keep"
ATTRIBUTIONS = ".github/public-attributions.json"
DEFAULT_PUBLIC_REPO = "unbrowse-ai/unbrowse"

# What must not reach the public tree, one `pattern<TAB>why` a line, in a file the public tree itself leaves out: a list
# of names to keep private is private too (27 Nov 2026: this list, kept here, went public in a sync pull request).
FORBIDDEN_LIST = ".github/public-tree-forbidden"

LOGIN_RE = re.compile(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$")
NOREPLY_ID_RE = re.compile(r"^(\d+)\+([A-Za-z0-9-]+)@users\.noreply\.github\.com$", re.IGNORECASE)
NOREPLY_PLAIN_RE = re.compile(r"^([A-Za-z0-9-]+)@users\.noreply\.github\.com$", re.IGNORECASE)
HEX_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")
REPO_RE = re.compile(r"^[^/\s]+/[^/\s]+$")
COAUTHOR_RE = re.compile(r"^\s*Co-authored-by:\s*(.+?)\s*<([^<>\s]+)>\s*$", re.IGNORECASE | re.MULTILINE)
PUBLIC_PR_RE = re.compile(r"^\s*Public-PR:\s*(?:([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+))?#?(\d+)\s*$", re.IGNORECASE | re.MULTILINE)

INTERNAL_LOGINS = frozenset({
    "lekt8",
    "lekt9",
    "unbrowse-sync",
})
INTERNAL_NAMES = frozenset({
    "lekt8",
    "lekt9",
    "lewis tham",
    "unbrowse-sync",
    "claude",
    "codex",
    "cursor",
    "copilot",
    "github-actions",
    "dependabot",
    "renovate",
})
INTERNAL_EMAILS = frozenset({
    "noreply@anthropic.com",
    "noreply@openai.com",
    "noreply@github.com",
    "actions@github.com",
    "unbrowse-sync@users.noreply.github.com",
})
INTERNAL_EMAILS_LIST = ".github/public-tree-internal-emails"
INTERNAL_OWNER_SENTINEL = "__internal__"


def forbidden(root=ROOT):
    """{pattern: why} from FORBIDDEN_LIST; empty where the list is absent (the public tree, where core's check ran)."""
    return dict(line.split("\t", 1) for line in listed(root, FORBIDDEN_LIST))


# A Markdown link's target: [text](target) or [text]: target. Text may run over lines; the target may not.
LINK = re.compile(r"\]\(\s*<?([^)\s>]+)>?(?:\s+(?:\"[^\"]*\"|\'[^\']*\'|\([^)]*\)))?\s*\)"
                  r"|^\s*\[[^\]]+\]:\s*<?(\S+?)>?(?:\s|$)", re.MULTILINE)


def listed(root, name):
    """The paths a list file names, one a line, # for a comment, a folder ending in /."""
    path = root / name
    if not path.is_file():
        return []
    return [l.strip() for l in path.read_text(encoding="utf-8").splitlines() if l.strip() and not l.startswith("#")]


def excluded(root=ROOT):
    return listed(root, EXCLUDE)


def kept(root=ROOT):
    return listed(root, KEEP)


def under(name, paths):
    return any(name == p or (p.endswith("/") and name.startswith(p)) for p in paths)


def tracked(root):
    out = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    return [n for n in out.decode().split("\0") if n]


def public_files(root=ROOT):
    skip = excluded(root)
    return [n for n in tracked(root) if not under(n, skip)]


def text_of(path):
    if path.is_symlink():
        # A sync copies a link as a link, so the target string is the text that goes public; git stores only
        # that string, and what it points at is never read (secret_scan.py reads a link the same way).
        return os.readlink(path) + "\n"
    if not path.is_file():
        return None
    data = path.read_bytes()
    if b"\0" in data[:8192]:
        return None
    return data.decode("utf-8", errors="ignore")


def _forbidden_matches_in_text(root, text):
    """Return list of (line_no, why, match_str) for forbidden patterns matching text."""
    rules = forbidden(root)
    if not rules or not text:
        return []
    pattern = re.compile("|".join(f"({p})" for p in rules), re.IGNORECASE)
    hits = []
    for n, line in enumerate(text.splitlines(), 1):
        m = pattern.search(line)
        if m:
            why = next(w for p, w in rules.items() if re.search(p, m.group(0), re.IGNORECASE))
            hits.append((n, why, m.group(0)))
    return hits


def names_found(root, files):
    """Each line of the public tree that names something forbidden(), as `file:line: why (match)`."""
    rules = forbidden(root)
    if not rules:
        return []
    pattern = re.compile("|".join(f"({p})" for p in rules), re.IGNORECASE)
    found = []
    for name in files:
        m = pattern.search(name)
        if m:
            why = next(w for p, w in rules.items() if re.search(p, m.group(0), re.IGNORECASE))
            found.append(f"{name}: {why} in the file name ({m.group(0)})")
        text = text_of(root / name)
        if text is None:
            continue
        for n, line in enumerate(text.splitlines(), 1):
            m = pattern.search(line)
            if m:
                why = next(w for p, w in rules.items() if re.search(p, m.group(0), re.IGNORECASE))
                found.append(f"{name}:{n}: {why} ({m.group(0)})")
    return found


def links_out(root, files):
    """Each link in a public Markdown file to a path the public tree leaves out, as `file:line: link to path`."""
    skip = excluded(root)
    found = []
    for name in files:
        if not name.lower().endswith((".md", ".mdx")):
            continue
        text = text_of(root / name)
        if text is None:
            continue
        for m in LINK.finditer(text):
            # As GitHub renders it: ?plain=1 and #row name the same file, and %2E is a dot.
            target = urllib.parse.unquote((m.group(1) or m.group(2)).split("#", 1)[0].split("?", 1)[0])
            if not target or re.match(r"^[a-z][a-z0-9+.-]*:", target, re.IGNORECASE):
                continue
            to = os.path.normpath(os.path.join(os.path.dirname(name), target)).replace(os.sep, "/")
            if under(to, skip) or under(to + "/", skip):
                line = text.count("\n", 0, m.start()) + 1
                found.append(f"{name}:{line}: links to {to}, which the public tree leaves out")
    return found


def list_kept_private(root):
    """The forbidden list must itself stay out of the public tree; where it is named there and absent, this is that tree."""
    if (root / FORBIDDEN_LIST).is_file() and not under(FORBIDDEN_LIST, excluded(root)):
        return [f"{FORBIDDEN_LIST}: the names to keep private would go public; add it to {EXCLUDE}"]
    if not (root / FORBIDDEN_LIST).is_file() and not under(FORBIDDEN_LIST, excluded(root)):
        return [f"{FORBIDDEN_LIST} is missing, so no name was checked"]
    return []


def load_attributions(root=ROOT):
    """Load `.github/public-attributions.json` if present; return None when absent."""
    path = pathlib.Path(root) / ATTRIBUTIONS
    if not path.is_file():
        return None
    return json.loads(path.read_text(encoding="utf-8"))


def _is_valid_rel_posix_path(path_str):
    if not isinstance(path_str, str) or not path_str:
        return False
    if path_str.startswith("/") or path_str.endswith("/") or "\\" in path_str or "//" in path_str:
        return False
    parts = path_str.split("/")
    if any(p in ("", ".", "..") for p in parts):
        return False
    return posixpath.normpath(path_str) == path_str


def attributions_invalid(root=ROOT):
    """Validate `.github/public-attributions.json` when present. Returns list of error strings."""
    root = pathlib.Path(root)
    path = root / ATTRIBUTIONS
    if not path.is_file():
        return []
    errors = []
    raw_bytes = path.read_bytes()
    if b"\r\n" in raw_bytes:
        errors.append(f"{ATTRIBUTIONS}: must use LF line endings")
    try:
        raw_text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        return [f"{ATTRIBUTIONS}: invalid UTF-8 ({exc})"]
    for line_no, why, match in _forbidden_matches_in_text(root, raw_text):
        errors.append(f"{ATTRIBUTIONS}:{line_no}: {why} ({match})")
    try:
        doc = json.loads(raw_text)
    except json.JSONDecodeError as exc:
        errors.append(f"{ATTRIBUTIONS}: invalid JSON ({exc})")
        return errors
    if not isinstance(doc, dict):
        return errors + [f"{ATTRIBUTIONS}: root must be a JSON object"]

    sv = doc.get("schema_version")
    if isinstance(sv, bool) or sv != 1:
        errors.append(f"{ATTRIBUTIONS}: schema_version must be 1, got {sv!r}")

    pub_repo = doc.get("public_repo")
    if not isinstance(pub_repo, str) or not REPO_RE.match(pub_repo):
        errors.append(f"{ATTRIBUTIONS}: public_repo must be 'owner/repo', got {pub_repo!r}")

    contributors = doc.get("contributors")
    if not isinstance(contributors, dict) or not contributors:
        errors.append(f"{ATTRIBUTIONS}: contributors must be a non-empty object")
        contributors = {}
    else:
        for login, info in contributors.items():
            if not isinstance(login, str) or not LOGIN_RE.match(login):
                errors.append(f"{ATTRIBUTIONS}: invalid contributor login {login!r}")
                continue
            if not isinstance(info, dict):
                errors.append(f"{ATTRIBUTIONS}: contributor {login!r} must be an object")
                continue
            gid = info.get("github_id")
            if isinstance(gid, bool) or not isinstance(gid, int) or gid <= 0:
                errors.append(f"{ATTRIBUTIONS}: contributor {login!r} github_id must be a positive int, got {gid!r}")
                continue
            name = info.get("name")
            if not isinstance(name, str) or not name.strip() or any(ch in name for ch in "<>\r\n"):
                errors.append(f"{ATTRIBUTIONS}: contributor {login!r} has invalid name {name!r}")
            expected_email = f"{gid}+{login}@users.noreply.github.com"
            email = info.get("email")
            if email != expected_email:
                errors.append(
                    f"{ATTRIBUTIONS}: contributor {login!r} email must be canonical {expected_email!r}, got {email!r}"
                )
            elif _is_internal_or_bot(name if isinstance(name, str) else login, email, extra_internal_emails=_extra_internal_emails(root)):
                errors.append(
                    f"{ATTRIBUTIONS}: contributor {login!r} must not be an internal maintainer, AI tool, or bot"
                )

    skip = excluded(root)
    entries = doc.get("attributions")
    if not isinstance(entries, list):
        errors.append(f"{ATTRIBUTIONS}: attributions must be a list")
    else:
        for idx, entry in enumerate(entries):
            prefix = f"{ATTRIBUTIONS}: attributions[{idx}]"
            if not isinstance(entry, dict):
                errors.append(f"{prefix}: must be an object")
                continue
            contrib = entry.get("contributor")
            if not isinstance(contrib, str) or contrib not in contributors:
                errors.append(f"{prefix}: unknown contributor {contrib!r}")
            prs = entry.get("prs")
            if not isinstance(prs, list) or any(isinstance(p, bool) or not isinstance(p, int) or p <= 0 for p in prs):
                errors.append(f"{prefix}: prs must be a list of positive integers")
            elif prs != sorted(set(prs)):
                errors.append(f"{prefix}: prs must be unique and sorted ascending")
            paths = entry.get("paths")
            if not isinstance(paths, list) or any(not isinstance(p, str) for p in paths):
                errors.append(f"{prefix}: paths must be a list of relative POSIX paths")
            else:
                if paths != sorted(set(paths)):
                    errors.append(f"{prefix}: paths must be unique and sorted ascending")
                for p in paths:
                    if not _is_valid_rel_posix_path(p):
                        errors.append(f"{prefix}: invalid relative POSIX path {p!r}")
                    elif under(p, skip):
                        errors.append(f"{prefix}: path {p!r} matches {EXCLUDE}")
            if "core_commits" in entry:
                commits = entry["core_commits"]
                if not isinstance(commits, list) or any(
                    not isinstance(c, str) or not HEX_SHA_RE.match(c) for c in commits
                ):
                    errors.append(f"{prefix}: core_commits must be a list of lowercase hex SHAs")
                elif commits != sorted(set(commits)):
                    errors.append(f"{prefix}: core_commits must be unique and sorted ascending")

    return errors


def problems(root=ROOT):
    files = public_files(root)
    return list_kept_private(root) + attributions_invalid(root) + names_found(root, files) + links_out(root, files)


def _extra_internal_emails(root):
    return {line.strip().lower() for line in listed(root, INTERNAL_EMAILS_LIST) if line.strip()}


def _is_internal_or_bot(name, email, extra_internal_emails=frozenset()):
    """Return True if (name, email) is an internal maintainer, local address, AI tool, or bot."""
    n = (name or "").strip().lower()
    e = (email or "").strip().lower()
    if not e or "@" not in e:
        return True
    if e.endswith(".local") or e.endswith(".localhost") or e.endswith("@localhost"):
        return True
    if e in INTERNAL_EMAILS or e in extra_internal_emails:
        return True
    if e.endswith("@anthropic.com") or e.startswith(("claude@", "codex@", "copilot@", "cursor@")):
        return True
    if "[bot]" in n or "[bot]" in e:
        return True
    if n in INTERNAL_NAMES or n.endswith(" bot"):
        return True
    m_id = NOREPLY_ID_RE.match(e)
    if m_id:
        login = m_id.group(2).lower()
        if login in INTERNAL_LOGINS or login.endswith("[bot]") or login.endswith("-bot"):
            return True
    m_plain = NOREPLY_PLAIN_RE.match(e)
    if m_plain:
        login = m_plain.group(1).lower()
        if login in INTERNAL_LOGINS or login.endswith("[bot]") or login.endswith("-bot"):
            return True
    return False


def _canonicalize_identity(name, email, ledger_contributors, extra_internal_emails=frozenset()):
    """Filter internal/bot/local identities and canonicalize to `<id>+<login>@users.noreply.github.com`.

    Fails closed for unknown personal/company emails: returns None unless the identity resolves to
    a ledger entry or an explicit GitHub `<id>+<login>@users.noreply.github.com` address.
    """
    if _is_internal_or_bot(name, email, extra_internal_emails=extra_internal_emails):
        return None
    raw_name = (name or "").strip()
    raw_email = (email or "").strip()
    by_login = {login.lower(): (login, info) for login, info in ledger_contributors.items()}
    by_email = {info["email"].lower(): (login, info) for login, info in ledger_contributors.items() if "email" in info}
    by_name = {info["name"].lower(): (login, info) for login, info in ledger_contributors.items() if "name" in info}

    # Direct match by canonical email
    if raw_email.lower() in by_email:
        login, info = by_email[raw_email.lower()]
        return {"login": login, "name": info["name"], "email": info["email"]}

    # Match `<id>+<login>@users.noreply.github.com`
    m_id = NOREPLY_ID_RE.match(raw_email)
    if m_id:
        gid, login = m_id.group(1), m_id.group(2)
        if login.lower() in by_login:
            canon_login, info = by_login[login.lower()]
            return {"login": canon_login, "name": info["name"], "email": info["email"]}
        return {
            "login": login,
            "name": raw_name or login,
            "email": f"{gid}+{login}@users.noreply.github.com",
        }

    # Match `<login>@users.noreply.github.com`
    m_plain = NOREPLY_PLAIN_RE.match(raw_email)
    if m_plain:
        login = m_plain.group(1)
        if login.lower() in by_login:
            canon_login, info = by_login[login.lower()]
            return {"login": canon_login, "name": info["name"], "email": info["email"]}

    # Match known ledger contributor by login / name / email local-part (scrubs personal emails!)
    local_part = raw_email.split("@", 1)[0].lower()
    for candidate in (raw_name.lower(), local_part):
        if candidate in by_login:
            canon_login, info = by_login[candidate]
            return {"login": canon_login, "name": info["name"], "email": info["email"]}
        if candidate in by_name:
            canon_login, info = by_name[candidate]
            return {"login": canon_login, "name": info["name"], "email": info["email"]}

    # Fail closed: never emit unmapped personal or company emails or guess logins from local-parts.
    return None


def _git_commits_in_range(src, source, since):
    """Return list of dicts {sha, author_name, author_email, body, files} for commits in `since..source`."""
    if not since:
        return []
    for ref in (since, source):
        verify = subprocess.run(["git", "rev-parse", "--verify", "--quiet", ref], cwd=src, capture_output=True)
        if verify.returncode != 0:
            raise ValueError(f"unresolvable git ref: {ref}")
    rev_range = f"{since}..{source}"
    sep_rec = "\x1e"
    sep_fld = "\x1f"
    fmt = f"{sep_rec}%H{sep_fld}%an{sep_fld}%ae{sep_fld}%B{sep_fld}"
    proc = subprocess.run(
        ["git", "log", f"--format={fmt}", "--name-only", "--no-renames", rev_range],
        cwd=src,
        capture_output=True,
        text=True,
        check=True,
    )
    commits = []
    for chunk in proc.stdout.split(sep_rec):
        if not chunk:
            continue
        parts = chunk.split(sep_fld, 4)
        if len(parts) < 5:
            continue
        sha, an, ae, body, files_raw = parts
        files = [line.strip() for line in files_raw.splitlines() if line.strip()]
        commits.append({
            "sha": sha.strip(),
            "author_name": an.strip(),
            "author_email": ae.strip(),
            "body": body,
            "files": files,
        })
    return commits


def _staged_paths(dest):
    out = subprocess.run(
        ["git", "diff", "--cached", "--name-only", "-z", "--no-renames"],
        cwd=dest,
        capture_output=True,
        check=True,
    ).stdout
    return [p for p in out.decode("utf-8").split("\0") if p]


def harvest_attributions(src, dest=None, source="HEAD", since=None, include_ledger=False):
    """Harvest external contributor attributions from git history (`since..source`) and `.github/public-attributions.json`.

    Only walks git commit history when `since` is explicitly supplied so default sync calls never scan
    unrelated historical commits. Fails closed (raises ValueError) if refs cannot be resolved or any
    emitted trailer matches `forbidden(src)`.
    """
    src = pathlib.Path(src)
    ledger_errs = attributions_invalid(src)
    if ledger_errs:
        raise ValueError(f"invalid attribution ledger: {ledger_errs[0]}")
    ledger = load_attributions(src) or {}
    public_repo = ledger.get("public_repo") or DEFAULT_PUBLIC_REPO
    ledger_contributors = ledger.get("contributors") or {}
    ledger_entries = ledger.get("attributions") or []
    extra_internal = _extra_internal_emails(src)

    # Map contributor canonical email -> {login, name, email, prs: set, paths: set}
    found_contribs = {}
    all_prs = set()
    file_owners = {}  # path -> set[email | INTERNAL_OWNER_SENTINEL]

    def record_contrib(ident, prs=(), paths=()):
        if ident is None:
            return
        key = ident["email"]
        if key not in found_contribs:
            found_contribs[key] = {
                "login": ident.get("login", ""),
                "name": ident["name"],
                "email": key,
                "prs": set(),
                "paths": set(),
            }
        rec = found_contribs[key]
        if not rec["login"] and ident.get("login"):
            rec["login"] = ident["login"]
        for pr in prs:
            rec["prs"].add(pr)
            all_prs.add(pr)
        for p in paths:
            rec["paths"].add(p)
            file_owners.setdefault(p, set()).add(key)

    def ledger_ident(login):
        info = ledger_contributors.get(login)
        if not info:
            return None
        email = str(info.get("email") or "").strip()
        if not NOREPLY_ID_RE.match(email):
            return None
        if _is_internal_or_bot(info.get("name", ""), email, extra_internal_emails=extra_internal):
            return None
        return {"login": login, "name": info["name"], "email": email}

    # Index ledger by PR and core_commits
    pr_to_entries = {}
    for entry in ledger_entries:
        for pr in entry.get("prs", []):
            pr_to_entries.setdefault(pr, []).append(entry)

    commits = _git_commits_in_range(src, source, since)
    range_changed_files = set()

    for c in commits:
        c_files = c["files"]
        range_changed_files.update(c_files)
        c_prs = []
        for m in PUBLIC_PR_RE.finditer(c["body"]):
            repo_ref = m.group(1)
            if repo_ref and repo_ref.lower() != public_repo.lower():
                continue
            pr_num = int(m.group(2))
            c_prs.append(pr_num)
            all_prs.add(pr_num)

        # Harvest Author and Co-authored-by trailers
        c_idents = []
        has_internal_coauthor = False
        author_ident = _canonicalize_identity(
            c["author_name"], c["author_email"], ledger_contributors, extra_internal_emails=extra_internal
        )
        if author_ident is not None:
            c_idents.append(author_ident)
        for m in COAUTHOR_RE.finditer(c["body"]):
            co_name, co_email = m.group(1), m.group(2)
            if _is_internal_or_bot(co_name, co_email, extra_internal_emails=extra_internal):
                has_internal_coauthor = True
                continue
            co_ident = _canonicalize_identity(
                co_name, co_email, ledger_contributors, extra_internal_emails=extra_internal
            )
            if co_ident is not None and all(x["email"] != co_ident["email"] for x in c_idents):
                c_idents.append(co_ident)

        for ident in c_idents:
            record_contrib(ident, prs=c_prs, paths=c_files)

        # Match ledger entries by PR (scoped to entry paths when the ledger lists paths)
        matched_ledger = False
        ledger_attributed_files = set()
        for pr_num in c_prs:
            for entry in pr_to_entries.get(pr_num, []):
                ident = ledger_ident(entry["contributor"])
                if ident is not None:
                    entry_paths = set(entry.get("paths") or [])
                    scoped = [p for p in c_files if p in entry_paths] if entry_paths else list(c_files)
                    if scoped:
                        matched_ledger = True
                        ledger_attributed_files.update(scoped)
                        record_contrib(ident, prs=[pr_num], paths=scoped)

        # Match ledger entries by core_commits
        sha = c["sha"].lower()
        for entry in ledger_entries:
            for csha in entry.get("core_commits", []):
                if sha == csha.lower() or sha.startswith(csha.lower()):
                    ident = ledger_ident(entry["contributor"])
                    if ident is not None:
                        entry_paths = set(entry.get("paths") or [])
                        scoped = [p for p in c_files if p in entry_paths] if entry_paths else list(c_files)
                        if scoped:
                            matched_ledger = True
                            ledger_attributed_files.update(scoped)
                            record_contrib(ident, prs=entry.get("prs", []), paths=scoped)
                    break

        # Record internal/unattributed ownership for files authored or co-authored by an internal
        # maintainer that are not exclusively attributed to an external PR port.
        if author_ident is None or has_internal_coauthor:
            for p in c_files:
                if has_internal_coauthor or not matched_ledger or c_idents or p not in ledger_attributed_files:
                    file_owners.setdefault(p, set()).add(INTERNAL_OWNER_SENTINEL)

    # Match ledger entries by staged/changed paths when include_ledger=True
    if include_ledger and ledger_entries:
        if dest is not None:
            target_paths = set(_staged_paths(pathlib.Path(dest)))
        elif since is not None:
            target_paths = range_changed_files
        else:
            target_paths = set(public_files(src))
        for entry in ledger_entries:
            overlap = sorted(p for p in entry.get("paths", []) if p in target_paths)
            if overlap:
                ident = ledger_ident(entry["contributor"])
                if ident is not None:
                    record_contrib(ident, prs=entry.get("prs", []), paths=overlap)

    contribs_sorted = []
    for rec in sorted(found_contribs.values(), key=lambda r: ((r["login"] or r["name"]).lower(), r["email"].lower())):
        contribs_sorted.append({
            "login": rec["login"],
            "name": rec["name"],
            "email": rec["email"],
            "prs": sorted(rec["prs"]),
            "paths": sorted(rec["paths"]),
        })

    sorted_prs = sorted(all_prs)
    trailers = [f"Co-authored-by: {c['name']} <{c['email']}>" for c in contribs_sorted]
    trailers += [f"Public-PR: {public_repo}#{n}" for n in sorted_prs]

    # Fail closed if any emitted trailer matches forbidden(src)
    for line in trailers:
        hits = _forbidden_matches_in_text(src, line)
        if hits:
            _, why, match = hits[0]
            raise ValueError(f"forbidden pattern in attribution trailer: {why} ({match}) in {line!r}")

    return {
        "public_repo": public_repo,
        "contributors": contribs_sorted,
        "prs": sorted_prs,
        "file_owners": {p: sorted(owners) for p, owners in sorted(file_owners.items())},
        "trailers": trailers,
    }


def format_trailers(attributions):
    """Format harvested attribution trailers as newline-terminated text (or empty string)."""
    trailers = (attributions or {}).get("trailers") or []
    return ("\n".join(trailers) + "\n") if trailers else ""


def sync(src, dest):
    """Make the checkout at dest hold src's public tree, keeping dest's own files. Returns (written, removed)."""
    files = public_files(src)
    keep = kept(src)
    wanted = set(files)
    removed = []
    for name in tracked(dest):
        if name not in wanted and not under(name, keep):
            (dest / name).unlink()
            removed.append(name)
    for name in files:
        if under(name, keep):
            continue
        a, b = src / name, dest / name
        if b.is_symlink() or b.is_file():
            b.unlink()
        elif b.is_dir():
            shutil.rmtree(b)
        b.parent.mkdir(parents=True, exist_ok=True)
        if a.is_symlink():
            os.symlink(os.readlink(a), b)
        else:
            shutil.copy2(a, b)
    subprocess.run(["git", "add", "-A"], cwd=dest, check=True)
    return files, removed


def overwritten(src, dest, names):
    """Each of names whose content on the public branch core never held: a change made on the public repository, which
    the sync replaces. As `file: subject of the public commit that last changed it`. Read from the content, not from
    commit titles: a public file whose bytes core had at any commit came from core."""
    if not names:
        return []
    listed_out = subprocess.run(["git", "ls-tree", "-r", "HEAD", "--", *names], cwd=dest, capture_output=True, text=True,
                                check=True).stdout.splitlines()
    public = {line.split("\t", 1)[1]: line.split()[2] for line in listed_out}
    raw = subprocess.run(["git", "log", "--all", "--format=", "--raw", "--no-abbrev", "--no-renames", "--", *names],
                         cwd=src, capture_output=True, text=True, check=True).stdout.splitlines()
    held = {blob for line in raw if line.startswith(":") for blob in line.split()[2:4]}
    found = []
    for name in names:
        if name in public and public[name] not in held:
            subject = subprocess.run(["git", "log", "-1", "--no-merges", "--format=%s", "HEAD", "--", name], cwd=dest,
                                     capture_output=True, text=True, check=True).stdout.strip()
            found.append(f"{name}: {subject}")
    return found


def report(src, dest, source, removed, attributions=None):
    """The sync pull request's body: what it brings, what it removes, public's own changes it replaces, and contributors."""
    out = subprocess.run(["git", "diff", "--cached", "--name-status", "--no-renames"], cwd=dest, capture_output=True,
                         text=True, check=True).stdout.splitlines()
    changed = [line.split("\t", 1)[1] for line in out if line[:1] in "MD"]
    lines = [f"unbrowse-core staging `{source}`, as the public tree: every file core tracks less the paths in "
             "`.github/public-tree-exclude`, with public's own (`.github/public-tree-keep`) left as they are. Made by "
             "`public-sync.yml` with `.github/scripts/public_tree.py`; checked first for client, home-folder and "
             "account names and for links to a path left out.", "",
             f"{len(out)} files change: {sum(l[:1] == 'A' for l in out)} added, {sum(l[:1] == 'M' for l in out)} "
             f"changed, {sum(l[:1] == 'D' for l in out)} removed.", ""]
    mine = overwritten(src, dest, changed)
    lines += ["## Public's own changes this replaces", ""]
    lines += ([f"- {m}" for m in mine] + ["", "Each was made on the public repository and is not in core: bring it to "
              "core first, or let this replace it."]) if mine else ["None."]
    lines += ["", "## Removed", ""] + ([f"- `{r}`" for r in sorted(removed)] if removed else ["None."])
    lines += ["", "## Contributor Acknowledgments", ""]
    contribs = (attributions or {}).get("contributors") or []
    if contribs:
        for c in contribs:
            label = f"@{c['login']}" if c.get("login") else c["name"]
            prs = c.get("prs") or []
            if prs:
                shown = ", ".join(f"#{n}" for n in prs[:10])
                if len(prs) > 10:
                    shown += f", … (+{len(prs) - 10} more)"
                lines.append(f"- {label} ({shown})")
            else:
                lines.append(f"- {label}")
    else:
        lines.append("None.")
    return "\n".join(lines) + "\n"


def _git_identity_env(dest):
    """Provide fallback committer/author env vars only when dest's git config lacks user.name/user.email."""
    env = os.environ.copy()
    has_name = subprocess.run(["git", "config", "user.name"], cwd=dest, capture_output=True).returncode == 0
    has_email = subprocess.run(["git", "config", "user.email"], cwd=dest, capture_output=True).returncode == 0
    if not has_name:
        env.setdefault("GIT_COMMITTER_NAME", "unbrowse-sync")
        env.setdefault("GIT_AUTHOR_NAME", "unbrowse-sync")
    if not has_email:
        env.setdefault("GIT_COMMITTER_EMAIL", "unbrowse-sync@users.noreply.github.com")
        env.setdefault("GIT_AUTHOR_EMAIL", "unbrowse-sync@users.noreply.github.com")
    return env


def _commit_staged(dest, message, author=None):
    """Commit currently staged changes if non-empty; return commit SHA or None."""
    if subprocess.run(["git", "diff", "--cached", "--quiet"], cwd=dest).returncode == 0:
        return None
    cmd = ["git", "commit", "-q", "-m", message]
    if author:
        cmd += ["--author", author]
    subprocess.run(cmd, cwd=dest, env=_git_identity_env(dest), check=True, capture_output=True)
    return subprocess.run(["git", "rev-parse", "HEAD"], cwd=dest, capture_output=True, text=True, check=True).stdout.strip()


def commit_sync(src, dest, title, attributions=None, per_contributor=False):
    """Commit a synced `dest` index, optionally splitting sole-owner files per contributor.

    When `per_contributor=True`, sole-owner changed files are committed per contributor using
    `--author "<name> <<email>>"` + that contributor's trailers, and remaining/shared files are
    committed in one final sync commit carrying ALL `Co-authored-by:` and `Public-PR:` trailers.
    Never creates empty commits and guarantees the final tree is byte-identical to `sync()`.
    """
    dest = pathlib.Path(dest)
    attributions = attributions or {}
    changed_paths = _staged_paths(dest)
    if not changed_paths:
        return []

    target_tree = subprocess.run(
        ["git", "write-tree"], cwd=dest, capture_output=True, text=True, check=True
    ).stdout.strip()

    all_trailers = attributions.get("trailers") or []
    public_repo = attributions.get("public_repo") or DEFAULT_PUBLIC_REPO

    if not per_contributor:
        msg = title if not all_trailers else f"{title}\n\n" + "\n".join(all_trailers)
        sha = _commit_staged(dest, msg)
        actual_tree = subprocess.run(
            ["git", "rev-parse", "HEAD^{tree}"], cwd=dest, capture_output=True, text=True, check=True
        ).stdout.strip()
        if actual_tree != target_tree:
            raise RuntimeError(f"commit_sync tree mismatch: expected {target_tree}, got {actual_tree}")
        return [sha] if sha else []

    contribs = attributions.get("contributors") or []
    contrib_by_email = {c["email"]: c for c in contribs}
    file_owners = attributions.get("file_owners") or {}

    sole_by_email = {}
    for p in changed_paths:
        raw_owners = file_owners.get(p, [])
        if len(raw_owners) == 1 and raw_owners[0] in contrib_by_email:
            sole_by_email.setdefault(raw_owners[0], []).append(p)

    # Reset index to HEAD (or clear index on unborn branch) while preserving the synced working tree.
    has_head = subprocess.run(["git", "rev-parse", "--verify", "--quiet", "HEAD"], cwd=dest, capture_output=True).returncode == 0
    if has_head:
        subprocess.run(["git", "reset", "-q"], cwd=dest, check=True)
    else:
        subprocess.run(["git", "rm", "-r", "--cached", "-q", "."], cwd=dest, check=True)

    commits = []
    for c in contribs:
        paths = sole_by_email.get(c["email"])
        if not paths:
            continue
        subprocess.run(["git", "add", "-A", "--", *paths], cwd=dest, check=True)
        c_trailers = [f"Co-authored-by: {c['name']} <{c['email']}>"]
        c_trailers += [f"Public-PR: {public_repo}#{n}" for n in c.get("prs", [])]
        label = c.get("login") or c["name"]
        msg = f"{title} ({label})\n\n" + "\n".join(c_trailers)
        sha = _commit_staged(dest, msg, author=f"{c['name']} <{c['email']}>")
        if sha:
            commits.append(sha)

    # Stage and commit remaining/shared files in one final sync commit with ALL trailers.
    subprocess.run(["git", "add", "-A"], cwd=dest, check=True)
    final_msg = title if not all_trailers else f"{title}\n\n" + "\n".join(all_trailers)
    sha = _commit_staged(dest, final_msg)
    if sha:
        commits.append(sha)

    actual_tree = subprocess.run(
        ["git", "rev-parse", "HEAD^{tree}"], cwd=dest, capture_output=True, text=True, check=True
    ).stdout.strip()
    if actual_tree != target_tree:
        raise RuntimeError(f"commit_sync tree mismatch: expected {target_tree}, got {actual_tree}")
    return commits


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check")

    t = sub.add_parser("trailers")
    t.add_argument("--source", default="HEAD", help="core commit/ref to inspect")
    t.add_argument("--since", default=None, help="base core commit/ref (exclusive)")
    t.add_argument("--dest", type=pathlib.Path, default=None, help="public repo checkout with staged changes")
    t.add_argument("--include-ledger", action="store_true", help="include ledger entries matching staged/changed paths")
    t.add_argument("--out", type=pathlib.Path, default=None, help="write harvested trailers to this file")

    s = sub.add_parser("sync")
    s.add_argument("--dest", required=True, type=pathlib.Path)
    s.add_argument("--report", type=pathlib.Path, help="write the pull request's body here")
    s.add_argument("--source", default="HEAD", help="the core commit being synced, for the report")
    s.add_argument("--since", default=None, help="base core commit/ref for attribution harvesting")
    s.add_argument("--trailers-file", type=pathlib.Path, default=None, help="write harvested attribution trailers here")
    s.add_argument("--include-ledger", action="store_true", help="include ledger entries matching staged changes")
    s.add_argument("--commit-per-contributor", action="store_true", help="commit sole-owner files per contributor")
    s.add_argument("--commit-title", default=None, help="commit title for the sync commit(s)")

    args = ap.parse_args(argv)
    found = problems(ROOT)
    for line in found:
        print(f"::error::{line}")
    if found:
        print(f"PUBLIC_TREE_REFUSED {len(found)} problems: nothing was copied")
        return 1
    if args.cmd == "check":
        print(f"PUBLIC_TREE_OK {len(public_files(ROOT))} files, {len(forbidden(ROOT))} names checked; leaves out "
              f"{', '.join(excluded(ROOT))}")
        return 0
    if args.cmd == "trailers":
        try:
            attributions = harvest_attributions(
                ROOT,
                dest=args.dest.resolve() if args.dest else None,
                source=args.source,
                since=args.since,
                include_ledger=args.include_ledger,
            )
        except ValueError as exc:
            print(f"::error::{exc}")
            print("PUBLIC_TREE_REFUSED 1 problems: attribution trailers refused")
            return 1
        text = format_trailers(attributions)
        if args.out:
            args.out.write_text(text, encoding="utf-8")
        if text:
            sys.stdout.write(text)
        return 0

    # Pre-sync attribution check so forbidden trailers refuse before touching dest.
    try:
        harvest_attributions(ROOT, dest=None, source=args.source, since=args.since, include_ledger=False)
    except ValueError as exc:
        print(f"::error::{exc}")
        print("PUBLIC_TREE_REFUSED 1 problems: nothing was copied")
        return 1

    dest = args.dest.resolve()
    written, removed = sync(ROOT, dest)
    try:
        attributions = harvest_attributions(
            ROOT,
            dest=dest,
            source=args.source,
            since=args.since,
            include_ledger=args.include_ledger,
        )
    except ValueError as exc:
        print(f"::error::{exc}")
        print("PUBLIC_TREE_REFUSED 1 problems: attribution trailers refused")
        return 1

    if args.trailers_file:
        args.trailers_file.write_text(format_trailers(attributions), encoding="utf-8")
    if args.report:
        args.report.write_text(report(ROOT, dest, args.source, removed, attributions=attributions), encoding="utf-8")
    if args.commit_per_contributor or args.commit_title:
        title = args.commit_title or f"sync: unbrowse-core {args.source}"
        commit_sync(ROOT, dest, title, attributions=attributions, per_contributor=args.commit_per_contributor)
    for name in removed:
        print(f"removed {name}")
    print(f"PUBLIC_TREE_SYNCED {len(written)} files; {len(removed)} removed from the public tree")
    return 0


if __name__ == "__main__":
    sys.exit(main())
