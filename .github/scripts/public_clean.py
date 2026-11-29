"""The cleaning phase: nothing secret or hidden leaves core for the public repository (UNB-307).

Lewis, 27 Nov 2026: "it should go through a cleaning phase before going public to ensure no secrets or hidden
information is shared".

    python3 -I .github/scripts/public_clean.py commit REV [--repo DIR] [--public-of] [--message F] [--body F]
                                                          [--names F] [--record F] [--json F]
        Cleans exactly the tree of commit REV (and the commit message and pull request body given), as git holds it:
        not a checkout, so what is checked is what is pushed. --public-of first leaves out what the commit's own
        .github/public-tree-exclude names (core's tree, read as the public tree it makes). Prints each finding as
        `file:line rule: why`, the matched value never (only its length), then one marker:
            PUBLIC_CLEAN_OK tree=<id> files=<n> findings=0
            PUBLIC_CLEAN_FAIL findings=<n>                  and exit 1
    python3 -I .github/scripts/public_clean.py audit [--repo DIR] REF...
        The one-off audit: each ref's tree, then every blob and commit message in the refs' whole history (git log
        --all), with the same rules and the secret scanner's own history mode. Findings redacted the same way.

What refuses, each fail closed (a check that could not run is a finding, never a pass):
  secret      the pinned secret scanner (gitleaks GITLEAKS_VERSION, its archive checked against SUMS) over every file,
              with its config fixed here so a file in the tree can't turn it off, plus .github/public-clean-rules'
              `secret:` shapes for the tokens this organisation holds
  file        a file whose kind is a credential: .env, *.pem, *.key, *.p12, credentials*.json, an SSH key
  session     in recorded data (a fixture, a recorded run, a HAR, a JSON-lines log): a Cookie, Set-Cookie,
              Authorization, x-api-key or bearer value that is not masked. MASK, or any value that reads as made up
              (short, or plain words), passes; a value with the length and spread of a real token refuses.
  hidden      .github/public-clean-rules' `hidden:` shapes (home folders, personal emails and phones, the tailnet,
              passwords in URLs, local MCP tokens, the owner's config paths, Linear links, hub ids) and, where core
              holds it, the private names list .github/public-tree-forbidden (clients, people, the owner's account)
  tree        a Markdown link to a path the public tree leaves out (it would 404 in public)
  unreadable  a file the cleaner can't read: an archive or compressed file, a submodule. A binary it reads as its
              printable strings, and lists in the report with every file over LARGE bytes.

Kept, by decision (Lewis's default, 27 Nov 2026): ticket ids (UNB-n) and repository names stay: public docs and
commits cite them, and they name no person or secret. Hub programme and run ids, memory ids, Linear links, and notes
of meetings or people go (`hidden:hub-id`, `hidden:linear-url`, `hidden:local-mcp-token`).

One allowlist, .github/public-clean-allow.json, read from the tree being cleaned: each entry names one file (no
folder, no wildcard), the one rule it silences there, the reason, and who approved it. An entry that matches nothing
is reported, so the list can't grow stale quietly."""
from __future__ import annotations

import argparse
import collections
import hashlib
import io
import json
import math
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
RULES = ".github/public-clean-rules"
NAMES = ".github/public-tree-forbidden"
ALLOW = ".github/public-clean-allow.json"
EXCLUDE = ".github/public-tree-exclude"
MASK = "‹masked›"
LARGE = 1_000_000

GITLEAKS_VERSION = "8.30.1"
# sha256 of each release archive, from gitleaks_8.30.1_checksums.txt (github.com/gitleaks/gitleaks, release v8.30.1).
SUMS = {
    "linux_x64": "551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb",
    "linux_arm64": "e4a487ee7ccd7d3a7f7ec08657610aa3606637dab924210b3aee62570fb4b080",
    "darwin_arm64": "b40ab0ae55c505963e365f271a8d3846efbc170aa17f2607f13df610a9aeb6a5",
    "darwin_x64": "dfe101a4db2255fc85120ac7f3d25e4342c3c20cf749f2c20a18081af1952709",
}
# The scanner's whole config: its own rules, and nothing a scanned tree's .gitleaks.toml or .gitleaksignore can add.
GITLEAKS_CONFIG = "[extend]\nuseDefault = true\n"

# Credential files, by name.
FILES = [
    ("file:env", re.compile(r"(?:^|/)\.env(?:\.(?!example$|sample$|template$|dist$)[^/]+)?$"), "an .env file holds a machine's secrets"),
    ("file:key", re.compile(r"\.(?:key|p12|pfx|jks|keystore|ppk|gpg)$|(?:^|/)id_(?:rsa|dsa|ecdsa|ed25519)$"),
     "a private key or key store (a certificate alone, *.pem, is read like any file: a private key in it refuses)"),
    ("file:credentials", re.compile(r"(?:^|/)(?:credentials[^/]*\.json|service[-_]?account[^/]*\.json|\.netrc|\.pypirc)$"),
     "a credentials file"),
]
# Recorded data: what a walk, a run or a site answered, kept as a fixture.
RECORDED = re.compile(r"(?:^|/)(?:fixtures?|recorded|recordings|captures?|runs|traces?|hars?)/|\.(?:har|jsonl)$")
SESSION_NAME = r"(?:cookie|set-cookie|authorization|proxy-authorization|x-api-key|api-key|x-auth-token|x-csrf-token)"
SESSION = [
    # "Cookie": "v", cookie: v, 'authorization' => 'v'
    re.compile(r"(?i)[\"']?\b" + SESSION_NAME + r"\b[\"']?\s*(?::|=>|=)\s*\"((?:[^\"\\]|\\.){1,8192})\""),
    re.compile(r"(?i)^\s*" + SESSION_NAME + r"\s*:\s*(.{1,8192})$"),
    # HAR: {"name": "Cookie", "value": "v"}
    re.compile(r"(?i)\"name\"\s*:\s*\"" + SESSION_NAME + r"\"\s*,\s*\"value\"\s*:\s*\"((?:[^\"\\]|\\.){1,8192})\""),
    re.compile(r"(?i)\bbearer\s+([A-Za-z0-9._~+/=-]{8,})"),
]
PLACEHOLDER = re.compile(r"(?i)‹[^›]*›|\[(?:masked|redacted|secret|token)\]|<[^>]*>|\$\{?[A-Z_]+\}?|\{\{[^}]*\}\}|\*{3,}"
                         r"|^(?:redacted|masked|x+|placeholder|example|test|fake|dummy|secret|token|none|null)$")
ARCHIVES = [(b"PK\x03\x04", "a zip archive"), (b"\x1f\x8b", "a gzip file"), (b"\xfd7zXZ\x00", "an xz file"),
            (b"(\xb5/\xfd", "a zstd file"), (b"BZh", "a bzip2 file"), (b"7z\xbc\xaf\x27\x1c", "a 7z archive"),
            (b"Rar!", "a rar archive"), (b"%PDF", "a PDF")]
# A password in an address: scheme://user:password@host.
URL_CREDENTIAL = re.compile(r"\b[a-z][a-z0-9+.-]*://([^\s/@:\"'<>]*):([^\s/@\"'<>]+)@([a-z0-9.-]+)", re.IGNORECASE)
# Hosts no one owns (RFC 2606/6761) and this machine: a password sent there is a test's.
RESERVED_HOST = re.compile(r"(?:^|\.)(?:example|test|invalid|localhost|local|internal|corp|lan)$|^example\.(?:com|org|net)$"
                           r"|^(?:127\.\d+\.\d+\.\d+|0\.0\.0\.0|\[?::1\]?)$|\.example\.(?:com|org|net)$", re.IGNORECASE)
LINK = re.compile(r"\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)|^\s*\[[^\]]+\]:\s*(\S+)", re.MULTILINE)


class Finding:
    def __init__(self, path, line, rule, why, size=0):
        self.path, self.line, self.rule, self.why, self.size = path, line, rule, why, size

    def text(self):
        where = f"{self.path}:{self.line}" if self.line else self.path
        held = f" [matched {self.size} chars, redacted]" if self.size else ""
        return f"{where} {self.rule}: {self.why}{held}"

    def key(self):
        return (self.path, self.rule)


# ---- reading git ----------------------------------------------------------------------------------------------------

def git(repo, *args, data=None):
    return subprocess.run(["git", *args], cwd=repo, input=data, capture_output=True, check=True).stdout


def entries(repo, rev):
    """[(mode, kind, oid, path)] of rev's tree, every file at every depth."""
    out = git(repo, "ls-tree", "-r", "-z", "--full-tree", rev)
    found = []
    for item in out.decode("utf-8", "surrogateescape").split("\0"):
        if item:
            meta, path = item.split("\t", 1)
            mode, kind, oid = meta.split()
            found.append((mode, kind, oid, path))
    return found


def blobs(repo, oids):
    """{oid: bytes} for each blob, read in one `git cat-file --batch`."""
    want = list(dict.fromkeys(oids))
    if not want:
        return {}
    out = git(repo, "cat-file", "--batch", data=("\n".join(want) + "\n").encode())
    got, at = {}, 0
    for oid in want:
        nl = out.index(b"\n", at)
        head = out[at:nl].split()
        size = int(head[2])
        got[oid] = out[nl + 1:nl + 1 + size]
        at = nl + 1 + size + 1
    return got


def listed(text):
    return [l.strip() for l in text.splitlines() if l.strip() and not l.lstrip().startswith("#")]


def under(name, paths):
    return any(name == p or (p.endswith("/") and name.startswith(p)) for p in paths)


# ---- rules ----------------------------------------------------------------------------------------------------------

def load_rules(text):
    """[(id, compiled, why)] from a rules file's text."""
    rules = []
    for line in listed(text):
        rid, pattern, why = line.split("\t", 2)
        rules.append((rid, re.compile(pattern), why))
    return rules


def load_names(text):
    """The private names list (pattern<TAB>why), as one rule each."""
    return [("hidden:private-name", re.compile(p, re.IGNORECASE), why) for p, why in
            (line.split("\t", 1) for line in listed(text))]


def entropy(s):
    if not s:
        return 0.0
    n = len(s)
    return -sum(c / n * math.log2(c / n) for c in collections.Counter(s).values())


def real_looking(value):
    """A session value with the length and spread of a token a site issued. Made-up values (short ones, words, a
    placeholder) are not: `sid=abc`, `Bearer test-token`, `‹masked›`."""
    value = value.strip().strip("\"'")
    if not value or PLACEHOLDER.search(value) and len(PLACEHOLDER.sub("", value).strip(" ;=")) < 12:
        return False
    for part in re.split(r"[;,\s]+", value):
        token = part.split("=", 1)[-1].strip("\"'")
        if PLACEHOLDER.fullmatch(token or "x"):
            continue
        if len(token) >= 20 and entropy(token) >= 3.7 and re.search(r"[0-9]", token) and re.search(r"[A-Za-z]", token):
            return True
    return False


def made_up(value):
    """A value a person typed to stand for a token, not one a service issued: a counting run (abcdefgh, 01234567), one
    character over and over, a placeholder, or too little spread for its length. A token a service issued has none of
    these (36 random characters hold such a run with odds far below one in a billion)."""
    body = re.sub(r"^(?:[a-z]{2,4}_|github_pat_|sk-(?:ant-|or-v1-|proj-)?|eyJ[^.]*\.eyJ[^.]*\.|0x)", "", value)
    low = body.lower()
    if PLACEHOLDER.search(body) or re.search(r"(.)\1{7}", body):
        return True
    if any(run in low for run in ("abcdefgh", "bcdefghi", "01234567", "12345678", "qwertyui", "deadbeef", "xxxxxxxx")):
        return True
    return len(body) >= 8 and entropy(body) < 3.0


def url_credential(line):
    """The length of the first address in line carrying a password that could be someone's, else 0: the host is a real
    one (not a reserved name or this machine) and the password is more than a word a test types."""
    for m in URL_CREDENTIAL.finditer(line):
        user, password, host = m.groups()
        if RESERVED_HOST.search(host) or PLACEHOLDER.search(password) or password.startswith(("$", "{", "%s", "%(")):
            continue
        if len(password) >= 8 and not made_up(password) and entropy(password) >= 2.5:
            return len(m.group(0))
    return 0


def scan_text(path, text, rules, recorded):
    found = []
    for n, line in enumerate(text.splitlines(), 1):
        if len(line) > 200_000:
            line = line[:200_000]
        for rid, pattern, why in rules:
            m = pattern.search(line)
            if m and not (rid.startswith("secret:") and rid != "secret:scanner-silenced" and made_up(m.group(0))):
                found.append(Finding(path, n, rid, why, len(m.group(0))))
        size = url_credential(line)
        if size:
            found.append(Finding(path, n, "hidden:url-credential", "an address that carries someone's password", size))
        if recorded:
            for pattern in SESSION:
                for m in pattern.finditer(line):
                    if real_looking(m.group(1)):
                        found.append(Finding(path, n, "session:unmasked", "a captured session value (cookie, "
                                             f"authorization, key or bearer) in recorded data; replace it with {MASK}",
                                             len(m.group(1))))
                        break
    return found


def unpacked(data, depth=0):
    """The text inside a file the cleaner can open: a PDF's streams, a gzip file, a zip archive's members (to a depth
    of 3). None when it can't (another compression, an encrypted or broken one)."""
    import gzip
    import zipfile
    import zlib
    if depth > 3:
        return None
    try:
        if data.startswith(b"%PDF"):
            parts = [printable(data)]
            for m in re.finditer(rb"stream\r?\n(.*?)\r?\nendstream", data, re.DOTALL):
                try:
                    parts.append(printable(zlib.decompress(m.group(1))))
                except zlib.error:
                    parts.append(printable(m.group(1)))
            return "\n".join(parts)
        if data.startswith(b"\x1f\x8b"):
            inner = gzip.decompress(data)
            return readable(inner, depth + 1)
        if data.startswith(b"PK\x03\x04"):
            out = []
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                for info in z.infolist():
                    if info.flag_bits & 0x1:
                        return None
                    inner = readable(z.read(info), depth + 1)
                    if inner is None:
                        return None
                    out.append(inner)
            return "\n".join(out)
    except (OSError, EOFError, ValueError, zipfile.BadZipFile, zlib.error):
        return None
    return None


def readable(data, depth=0):
    """A file's text: itself, its printable strings when binary, or what unpacked() opens. None when unreadable."""
    if any(data.startswith(magic) for magic, _ in ARCHIVES):
        return unpacked(data, depth)
    return printable(data) if b"\0" in data[:8192] else data.decode("utf-8", "replace")


def printable(data):
    """A binary's printable runs, one a line, the way `strings` reads it."""
    return "\n".join(m.group(0).decode("ascii") for m in re.finditer(rb"[\x20-\x7e]{6,}", data))


def links_out(path, text, tree_paths, skip):
    found = []
    if not path.endswith((".md", ".mdx")):
        return found
    for m in LINK.finditer(text):
        target = (m.group(1) or m.group(2)).split("#", 1)[0]
        if not target or re.match(r"^[a-z][a-z0-9+.-]*:", target, re.IGNORECASE):
            continue
        to = os.path.normpath(os.path.join(os.path.dirname(path), target)).replace(os.sep, "/")
        if (under(to, skip) or under(to + "/", skip)) and to not in tree_paths:
            found.append(Finding(path, text.count("\n", 0, m.start()) + 1, "tree:link-out",
                                 f"links to {to}, which the public tree leaves out"))
    return found


# ---- the secret scanner ---------------------------------------------------------------------------------------------

def gitleaks():
    """The pinned gitleaks binary: GITLEAKS (a path) when set and it says it is GITLEAKS_VERSION, else the release
    archive for this machine, downloaded once into the cache and checked against SUMS. Raises when it can't be had."""
    given = os.environ.get("GITLEAKS")
    if given:
        version = subprocess.run([given, "version"], capture_output=True, text=True).stdout.strip()
        if version != GITLEAKS_VERSION:
            raise RuntimeError(f"GITLEAKS={given} says {version or 'nothing'}, not {GITLEAKS_VERSION}")
        return given
    osname = {"Linux": "linux", "Darwin": "darwin"}.get(platform.system())
    arch = {"x86_64": "x64", "amd64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(platform.machine().lower())
    kind = f"{osname}_{arch}"
    if kind not in SUMS:
        raise RuntimeError(f"no pinned gitleaks for {platform.system()} {platform.machine()}")
    cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME") or pathlib.Path.home() / ".cache") / "unbrowse" / \
        f"gitleaks-{GITLEAKS_VERSION}-{kind}"
    binary = cache / "gitleaks"
    if binary.is_file():
        return str(binary)
    url = (f"https://github.com/gitleaks/gitleaks/releases/download/v{GITLEAKS_VERSION}/"
           f"gitleaks_{GITLEAKS_VERSION}_{kind}.tar.gz")
    with urllib.request.urlopen(url, timeout=60) as r:
        archive = r.read()
    if hashlib.sha256(archive).hexdigest() != SUMS[kind]:
        raise RuntimeError(f"{url} does not match its pinned sha256")
    cache.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(archive)) as t:
        member = t.getmember("gitleaks")
        tmp = cache / "gitleaks.part"
        tmp.write_bytes(t.extractfile(member).read())
    tmp.chmod(0o755)
    tmp.replace(binary)
    return str(binary)


def run_gitleaks(mode, target, names, log_opts="--all"):
    """[(path, line, rule)] the scanner found, `names` mapping its file paths back to ours. Raises on any error. The
    scanner's report holds each value; it is read here only to tell a made-up one, in a scratch folder removed at once,
    and no value is kept or printed."""
    binary = gitleaks()
    with tempfile.TemporaryDirectory() as tmp:
        config, report, ignore = pathlib.Path(tmp, "gitleaks.toml"), pathlib.Path(tmp, "report.json"), pathlib.Path(tmp, "ignore")
        config.write_text(GITLEAKS_CONFIG)
        ignore.mkdir()
        argv = [binary, mode, str(target), "--config", str(config), "--gitleaks-ignore-path", str(ignore),
                "--no-banner", "--no-color", "--log-level", "error", "-f", "json", "-r", str(report), "--exit-code", "0"]
        if mode == "git":
            argv += ["--log-opts", log_opts]
        r = subprocess.run(argv, capture_output=True, text=True, env={**os.environ, "GITLEAKS_CONFIG": ""})
        if r.returncode != 0 or not report.is_file():
            raise RuntimeError(f"gitleaks exited {r.returncode}: {(r.stderr or r.stdout).strip()[-300:]}")
        found = json.loads(report.read_text() or "[]") or []
    out = []
    for f in found:
        path = f.get("File") or ""
        path = names.get(path, path)
        if f.get("Commit"):
            path = f"{path}@{f['Commit'][:9]}"
        secret = f.get("Secret") or ""
        if secret and made_up(secret):
            continue
        out.append((path, f.get("StartLine") or 0, f"secret:gitleaks:{f.get('RuleID')}"))
    return out


# ---- the allowlist --------------------------------------------------------------------------------------------------

def load_allow(text, tree_paths):
    """{(path, rule): entry} and the problems with the list itself (each one a finding: a bad entry silences nothing)."""
    allow, problems = {}, []
    if text is None:
        return allow, problems
    try:
        items = json.loads(text).get("entries", [])
    except (ValueError, AttributeError) as e:
        return allow, [Finding(ALLOW, 0, "allow:unreadable", f"the allowlist is not JSON with `entries`: {e}")]
    for i, e in enumerate(items):
        path, rule = str(e.get("path") or ""), str(e.get("rule") or "")
        bad = ("a path" if not path else "a folder" if path.endswith("/") or path not in tree_paths and
               any(p.startswith(path.rstrip("/") + "/") for p in tree_paths) else "a wildcard" if re.search(r"[*?\[]", path)
               else "a rule" if not rule else "a reason" if not str(e.get("reason") or "").strip()
               else "who approved it" if not str(e.get("approved_by") or "").strip() else None)
        if bad:
            problems.append(Finding(ALLOW, 0, "allow:entry", f"entry {i} ({path or '?'}) needs {bad}: it names one "
                                    "file, the rule it silences, the reason and who approved it"))
            continue
        allow[(path, rule)] = e
    return allow, problems


# ---- the clean ------------------------------------------------------------------------------------------------------

class Report:
    def __init__(self):
        self.findings, self.allowed, self.binary, self.large, self.unused, self.notes = [], [], [], [], [], []
        self.tree, self.files = "", 0

    def lines(self):
        out = [f.text() for f in self.findings]
        if self.allowed:
            out.append(f"allowed by {ALLOW}: {len(self.allowed)} finding(s) in "
                       f"{len({(f.path, f.rule) for f in self.allowed})} entries")
        out += [f"allowlist entry matched nothing: {p} {r}" for p, r in self.unused]
        if self.binary:
            out.append(f"binary files read as their printable strings: {len(self.binary)}")
            out += [f"  {p}" for p in self.binary[:200]]
        out += [f"large file: {p} ({n} bytes)" for p, n in self.large]
        out += self.notes
        out.append(self.marker())
        return out

    def marker(self):
        if self.findings:
            return f"PUBLIC_CLEAN_FAIL findings={len(self.findings)}"
        return f"PUBLIC_CLEAN_OK tree={self.tree} files={self.files} findings=0"


def merge(found):
    """One finding a line: where a named rule and the scanner both hit, the named rule says it."""
    seen, out = set(), []
    for f in sorted(found, key=lambda f: (f.path, f.line, f.rule.startswith("secret:gitleaks:"), f.rule)):
        key = (f.path, f.line, f.rule.split(":")[0]) if f.line else (f.path, 0, f.rule)
        if key in seen:
            continue
        seen.add(key)
        out.append(f)
    return out


def clean(repo, rev, public_of=False, texts=None, names_text=None, scanner=True):
    """The cleaning phase over commit rev's tree in repo, plus `texts` ({label: text}, e.g. the commit message and
    the pull request body). Returns a Report."""
    rep = Report()
    items = entries(repo, rev)
    by_path = {p: (mode, kind, oid) for mode, kind, oid, p in items}
    content = blobs(repo, [oid for mode, kind, oid, p in items if kind == "blob"])
    skip = listed(content[by_path[EXCLUDE][2]].decode("utf-8", "replace")) if EXCLUDE in by_path else []
    if public_of:
        items = [i for i in items if not under(i[3], skip)]
        by_path = {p: (mode, kind, oid) for mode, kind, oid, p in items}
    tree_paths = set(by_path)
    rep.files = len(items)
    rep.tree = public_tree_id(repo, rev, items) if public_of else git(repo, "rev-parse", f"{rev}^{{tree}}").decode().strip()
    read = lambda name: content[by_path[name][2]].decode("utf-8", "replace") if name in by_path else None
    rules_text = read(RULES)
    if rules_text is None:
        rules_text = (ROOT / RULES).read_text(encoding="utf-8")
        rep.notes.append(f"{RULES} is not in this tree: read core's own")
    rules = load_rules(rules_text)
    if (ROOT / NAMES).is_file():
        # The names the tree's own core holds and the ones this core holds, both: a list can only grow stricter.
        own = (ROOT / NAMES).read_text(encoding="utf-8")
        names_text = "\n".join(dict.fromkeys(listed((names_text or "") + "\n" + own)))
    if names_text:
        rules += load_names(names_text)
        rep.notes.append(f"private names checked: {len(listed(names_text))}")
    else:
        rep.notes.append(f"private names: {NAMES} is core's alone and not here; core's cleaner checked them before this "
                         "tree left core")
    found = []
    allow_text = read(ALLOW)
    if allow_text is None and (ROOT / ALLOW).is_file():
        allow_text = (ROOT / ALLOW).read_text(encoding="utf-8")
        rep.notes.append(f"{ALLOW} is not in this tree: read core's own")
    allow, problems = load_allow(allow_text, tree_paths)
    found += problems
    scan_dir = tempfile.mkdtemp(prefix="public-clean-")
    names = {}
    try:
        for mode, kind, oid, path in items:
            if kind != "blob":
                found.append(Finding(path, 0, "unreadable:submodule", "a submodule: its files are not in this tree to read"))
                continue
            for rid, pattern, why in FILES:
                if pattern.search(path):
                    found.append(Finding(path, 0, rid, why))
            data = content[oid]
            if len(data) > LARGE:
                rep.large.append((path, len(data)))
            if mode == "120000":
                text = data.decode("utf-8", "replace")
            else:
                text = readable(data)
                if text is None:
                    kindof = next((what for magic, what in ARCHIVES if data.startswith(magic)), "a file")
                    found.append(Finding(path, 0, "unreadable:archive", f"{kindof} the cleaner can't open to read"))
                    continue
                if b"\0" in data[:8192] or any(data.startswith(m) for m, _ in ARCHIVES):
                    rep.binary.append(path)
            found += scan_text(path, text, rules, bool(RECORDED.search(path)))
            found += links_out(path, text, tree_paths, skip)
            if mode != "120000":
                dest = pathlib.Path(scan_dir, "t", f"{len(names):06d}")
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(data)
                names[str(dest)] = path
        for label, text in (texts or {}).items():
            found += scan_text(label, text or "", rules, True)
            dest = pathlib.Path(scan_dir, "t", f"{len(names):06d}")
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(text or "")
            names[str(dest)] = label
        if scanner:
            try:
                for path, line, rid in run_gitleaks("dir", pathlib.Path(scan_dir, "t"), names):
                    found.append(Finding(path, line, rid, "the secret scanner (gitleaks "
                                         f"{GITLEAKS_VERSION}) found a credential"))
            except Exception as e:  # a scanner that did not run is a finding, never a pass
                found.append(Finding("(secret scanner)", 0, "secret:scanner-missing",
                                     f"gitleaks {GITLEAKS_VERSION} did not run, so nothing was scanned for secrets: {e}"))
        else:
            found.append(Finding("(secret scanner)", 0, "secret:scanner-missing", "the secret scanner was not asked"))
    finally:
        shutil.rmtree(scan_dir, ignore_errors=True)
    used = set()
    for f in merge(found):
        if f.key() in allow:
            rep.allowed.append(f)
            used.add(f.key())
        else:
            rep.findings.append(f)
    rep.unused = sorted(k for k in allow if k not in used)
    return rep


def public_tree_id(repo, rev, items):
    """The id of the tree `items` make (rev's tree less what is left out), written with a scratch index."""
    with tempfile.TemporaryDirectory() as tmp:
        env = {**os.environ, "GIT_INDEX_FILE": os.path.join(tmp, "index")}
        info = "".join(f"{mode} {oid}\t{path}\n" for mode, kind, oid, path in items)
        subprocess.run(["git", "update-index", "--add", "--index-info"], cwd=repo, input=info.encode(), env=env, check=True)
        return subprocess.run(["git", "write-tree"], cwd=repo, env=env, capture_output=True, text=True, check=True).stdout.strip()


def audit(repo, refs):
    """Each ref's tree, then the whole history's blobs and messages."""
    out = []
    for ref in refs:
        rep = clean(repo, ref)
        out.append(f"## {ref} (tree {rep.tree[:12]})")
        out += rep.lines()
    rules = load_rules((ROOT / RULES).read_text(encoding="utf-8"))
    if (ROOT / NAMES).is_file():
        rules += load_names((ROOT / NAMES).read_text(encoding="utf-8"))
    commits = git(repo, "rev-list", *refs).decode().split()
    objs = [l.split(" ", 1) for l in git(repo, "rev-list", "--objects", *refs).decode().splitlines() if " " in l]
    kinds = dict(l.split() for l in git(repo, "cat-file", "--batch-check=%(objectname) %(objecttype)", data=(
        "\n".join(o for o, _ in objs) + "\n").encode()).decode().splitlines())
    seen, found = set(), []
    paths_of = collections.defaultdict(set)
    for oid, path in objs:
        if kinds.get(oid) == "blob":
            paths_of[oid].add(path)
    content = blobs(repo, list(paths_of))
    for oid, data in content.items():
        path = sorted(paths_of[oid])[0]
        text = readable(data) or ""
        for f in scan_text(f"{path}@{oid[:9]}", text, rules, bool(RECORDED.search(path))):
            if (path, f.rule) not in seen:
                seen.add((path, f.rule))
                found.append(f)
    for c in commits:
        msg = git(repo, "log", "-1", "--format=%B", c).decode("utf-8", "replace")
        found += scan_text(f"commit {c[:9]} message", msg, rules, True)
    try:
        found += [Finding(p, l, r, "the secret scanner's history mode found a credential")
                  for p, l, r in run_gitleaks("git", pathlib.Path(repo), {}, " ".join(refs))]
    except Exception as e:
        found.append(Finding("(secret scanner)", 0, "secret:scanner-missing", f"gitleaks history did not run: {e}"))
    out.append(f"## history: {len(commits)} commits, {len(content)} blobs")
    out += [f.text() for f in found]
    out.append(f"AUDIT findings={len(found)}")
    return out, len(found)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("commit")
    c.add_argument("rev")
    c.add_argument("--repo", default=".")
    c.add_argument("--public-of", action="store_true", help="leave out what the commit's public-tree-exclude names")
    c.add_argument("--message", help="a file holding the commit message bound for public")
    c.add_argument("--body", help="a file holding the pull request body (and title) bound for public")
    c.add_argument("--names", help="the private names list (default: core's own, where this runs in core)")
    c.add_argument("--record", help="write the report, ending in its marker, here")
    c.add_argument("--json", help="write the findings as JSON here (rule, file, line; never a value)")
    a = sub.add_parser("audit")
    a.add_argument("refs", nargs="+")
    a.add_argument("--repo", default=".")
    args = ap.parse_args(argv)
    if args.cmd == "audit":
        lines, n = audit(args.repo, args.refs)
        print("\n".join(lines))
        return 1 if n else 0
    texts = {}
    for label, path in (("(commit message)", args.message), ("(pull request body)", args.body)):
        if path:
            texts[label] = pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    names_text = pathlib.Path(args.names).read_text(encoding="utf-8") if args.names else None
    rep = clean(args.repo, args.rev, args.public_of, texts, names_text)
    lines = rep.lines()
    for line in lines[:-1]:
        print(("::error::" if line in {f.text() for f in rep.findings} and os.environ.get("GITHUB_ACTIONS") else "") + line)
    print(lines[-1])
    if args.record:
        pathlib.Path(args.record).write_text("\n".join(lines) + "\n")
    if args.json:
        pathlib.Path(args.json).write_text(json.dumps({"tree": rep.tree, "files": rep.files, "findings": [
            {"file": f.path, "line": f.line, "rule": f.rule, "why": f.why} for f in rep.findings]}, indent=1))
    return 1 if rep.findings else 0


if __name__ == "__main__":
    sys.exit(main())
