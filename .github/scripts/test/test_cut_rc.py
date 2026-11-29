"""Cutting a release candidate, the cleaning phase, and the bench keyed by source (UNB-307).

Lewis, 27 Nov 2026: "make cutting a release candidate for unbrowse run the 1k benchmark" (the bench in core, "Core,
same source") and "it should go through a cleaning phase before going public to ensure no secrets or hidden
information is shared". Every planted value here is made at test time, so this file holds none for the cleaner to
find in core's own tree."""
import importlib.util
import json
import os
import pathlib
import random
import re
import shutil
import stat
import string
import subprocess
import sys
import tempfile
import unittest
import zipfile

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
SCRIPTS = ROOT / ".github/scripts"


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


cut_rc = load("cut_rc")
public_clean = load("public_clean")
source_digest = load("source_digest")
checks_green = load("checks_green")
promotion_gate = load("promotion_gate")

RNG = random.SystemRandom()
IDENT = ["-c", "user.name=t", "-c", "user.email=t@t.invalid", "-c", "init.defaultBranch=staging", "-c",
         "commit.gpgsign=false"]


def token(n, alphabet=string.ascii_letters + string.digits):
    """A value with a real token's spread, drawn now: never a counting run or a repeat."""
    while True:
        value = "".join(RNG.choice(alphabet) for _ in range(n))
        mixed = all(re.search(c, value) for c in (r"\d", r"[A-Za-z]") if re.search(c, alphabet))
        if not public_clean.made_up(value) and mixed:
            return value


def git(cwd, *args):
    return subprocess.run(["git", *IDENT, *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def write(top, files):
    for name, text in files.items():
        path = top / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


class Sites:
    """A core checkout with a core remote and a public remote, both bare, as the cut sees them."""

    def __init__(self, tmp, extra=None, subject="feat: a change"):
        self.tmp = pathlib.Path(tmp)
        self.core_remote = self.tmp / "core.git"
        self.public_remote = self.tmp / "public.git"
        self.core = self.tmp / "core"
        for bare in (self.core_remote, self.public_remote):
            subprocess.run(["git", "init", "-q", "--bare", "-b", "staging", str(bare)], check=True)
        pub = self.tmp / "public-work"
        pub.mkdir()
        git(pub, "init", "-q", "-b", "staging")
        write(pub, {"README.md": "public readme\n", "CHANGELOG.md": "public's release notes\n"})
        git(pub, "add", "-A")
        git(pub, "commit", "-qm", "feat: Unbrowse 13")
        git(pub, "push", "-q", str(self.public_remote), "staging")
        self.public_staging = git(pub, "rev-parse", "HEAD")
        self.core.mkdir()
        git(self.core, "init", "-q", "-b", "staging")
        files = {
            ".github/public-tree-exclude": "private/\n.github/public-tree-forbidden\n",
            ".github/public-tree-keep": "CHANGELOG.md\n",
            ".github/public-tree-forbidden": "acme ?corp\ta client's name\n",
            ".github/public-clean-rules": (ROOT / ".github/public-clean-rules").read_text(),
            "README.md": "core readme\n",
            "CHANGELOG.md": "core's changelog, never public's\n",
            "private/ledger.md": "internal\n",
            "unbrowse-node/src/main.rs": "fn main() {}\n",
            "unbrowse-browser/cli/lib.rs": "pub fn go() {}\n",
            "unbrowse-sdk/python/x.py": "x = 1\n",
        }
        files.update(extra or {})
        write(self.core, files)
        git(self.core, "add", "-A")
        git(self.core, "commit", "-qm", subject)
        git(self.core, "remote", "add", "origin", str(self.core_remote))
        git(self.core, "push", "-q", "origin", "staging")
        self.sha = git(self.core, "rev-parse", "HEAD")

    def cut(self, *argv):
        lines = []
        code = cut_rc.main([*argv, "--repo", str(self.core), "--core-remote", "origin", "--public",
                            str(self.public_remote)], out=lines.append)
        return code, "\n".join(lines)

    def heads(self, remote):
        out = subprocess.run(["git", "ls-remote", "--heads", str(remote)], capture_output=True, text=True,
                             check=True).stdout
        return {line.split("\t")[1].removeprefix("refs/heads/"): line.split("\t")[0] for line in out.splitlines()}


class CuttingAReleaseCandidateRunsThe1kBench(unittest.TestCase):
    """(a) The cut pushes core release/X.Y, the push Gate 1k starts on, and the public release/X.Y as one clean commit
    with no core history."""

    def test_cutting_a_release_candidate_pushes_core_release_and_one_clean_public_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp)
            code, out = s.cut("rc", "13.2")
            self.assertEqual(code, 0, out)
            self.assertIn("PUBLIC_CLEAN_OK tree=", out)
            m = re.search(r"^RC_CUT core=release/13\.2@(\w+) public=release/13\.2@(\w+) src=([0-9a-f]{64}) tree=(\w+)$",
                          out, re.MULTILINE)
            self.assertTrue(m, out)
            core_heads, public_heads = s.heads(s.core_remote), s.heads(s.public_remote)
            self.assertEqual(core_heads["release/13.2"], s.sha, "core's release branch is the approved staging commit")
            public = public_heads["release/13.2"]
            self.assertTrue(public.startswith(m.group(2)))
            pub = pathlib.Path(tmp) / "check"
            subprocess.run(["git", "clone", "-q", str(s.public_remote), str(pub)], check=True)
            git(pub, "checkout", "-q", "release/13.2")
            self.assertEqual(git(pub, "rev-list", "--parents", "-n", "1", "HEAD").split()[1:], [s.public_staging],
                             "one commit on public staging")
            self.assertNotEqual(subprocess.run(["git", "cat-file", "-e", s.sha], cwd=pub).returncode, 0,
                                "no core commit reaches public")
            files = set(git(pub, "ls-files").split())
            self.assertNotIn("private/ledger.md", files)
            self.assertNotIn(".github/public-tree-forbidden", files)
            self.assertEqual((pub / "CHANGELOG.md").read_text(), "public's release notes\n", "public keeps its own")
            self.assertEqual(source_digest.of("HEAD", cwd=pub), m.group(3))
            self.assertEqual(source_digest.of(s.sha, cwd=s.core), m.group(3), "the same source on both sides")

    def test_a_dry_run_builds_and_cleans_and_pushes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp)
            code, out = s.cut("rc", "13.2", "--dry-run")
            self.assertEqual(code, 0, out)
            self.assertIn("PUBLIC_CLEAN_OK", out)
            self.assertIn("RC_CUT_DRY core=release/13.2@", out)
            self.assertEqual(set(s.heads(s.core_remote)), {"staging"})
            self.assertEqual(s.heads(s.public_remote), {"staging": s.public_staging})

    def test_a_candidate_can_be_cut_after_public_staging_has_synced(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp)
            self.assertEqual(s.cut("sync", "--no-pr")[0], 0)
            public = s.tmp / "public-work"
            git(public, "fetch", str(s.public_remote), "sync/core-staging")
            git(public, "push", str(s.public_remote), "FETCH_HEAD:refs/heads/staging")
            code, out = s.cut("rc", "13.2")
            self.assertEqual(code, 0, out)
            self.assertIn("RC_CUT core=release/13.2@", out)
            self.assertEqual(s.heads(s.core_remote)["release/13.2"], s.sha)
            self.assertIn("release/13.2", s.heads(s.public_remote))

    def test_a_release_line_is_cut_once_and_only_from_staging(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp)
            self.assertEqual(s.cut("rc", "13.2")[0], 0)
            code, out = s.cut("rc", "13.2")
            self.assertEqual(code, 1)
            self.assertIn("already has release/13.2", out)
            git(s.core, "commit", "-q", "--allow-empty", "-m", "not on staging")
            code, out = s.cut("rc", "13.3", "--sha", "HEAD")
            self.assertEqual(code, 1)
            self.assertIn("is not on origin's staging", out)

    def test_gate_1k_fires_on_the_release_branch_the_cut_pushes(self):
        doc = yaml.safe_load((ROOT / ".github/workflows/gate-1k.yml").read_text())
        on = doc.get("on", doc.get(True))
        patterns = on["push"]["branches"]
        glob = lambda p: re.fullmatch(re.escape(p).replace(r"\*\*", ".*").replace(r"\*", "[^/]*"), "release/13.2")
        self.assertTrue(any(glob(p) for p in patterns), patterns)
        self.assertEqual(doc["jobs"]["bench"]["with"]["scope"], "top1k")
        self.assertEqual(doc["jobs"]["bench"]["if"], "github.repository == 'unbrowse-ai/unbrowse-core'")

    def test_the_sync_takes_the_same_build_and_clean(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp)
            code, out = s.cut("sync", "--no-pr")
            self.assertEqual(code, 0, out)
            self.assertIn("PUBLIC_CLEAN_OK", out)
            self.assertIn("PUBLIC_SYNC_OK", out)
            self.assertIn("sync/core-staging", s.heads(s.public_remote))
            sync = ROOT / ".github/workflows/public-sync.yml"
            if sync.is_file():  # core's alone: the public tree leaves it out (.github/public-tree-exclude)
                self.assertIn("cut_rc.py sync", sync.read_text(), "public-sync.yml syncs by the same path")


class NothingSecretOrHiddenReachesThePublicRepo(unittest.TestCase):
    """(d) Each planted value makes the cut refuse with PUBLIC_CLEAN_FAIL and push nothing, and the output never holds
    the value."""

    def plants(self):
        home = "/" + "home" + "/" + "deck"
        cookie = token(32)
        return {
            "a GitHub token in a source file": ({"unbrowse-node/src/auth.rs": f'const T: &str = "ghp_{token(36)}";\n'},
                                                "feat: a change", "secret:github-token"),
            "a real-shaped cookie in a recorded fixture": (
                {"unbrowse-node/tests/fixtures/walk.har":
                 json.dumps({"headers": [{"name": "Cookie", "value": f"sessionid={cookie}"}]}) + "\n"},
                "feat: a change", "session:unmasked"),
            "a home folder in a doc": ({"docs/setup.md": f"Run it from `{home}/work/unbrowse-core`.\n"},
                                       "feat: a change", "hidden:"),
            "a client's name in a commit message": ({}, "fix: the Acme" + " Corp worker answers", "hidden:private-name"),
            "a password in a URL": ({"scripts/push.sh": f"git push https://deploy:{token(16)}@git.internal-host.io/x\n"},
                                    "feat: a change", "hidden:url-credential"),
            "an .env file": ({".env": "MODE=1\n"}, "feat: a change", "file:env"),
        }

    def test_each_planted_secret_or_name_refuses_the_cut_pushes_nothing_and_is_never_printed(self):
        for what, (files, subject, rule) in self.plants().items():
            with self.subTest(what), tempfile.TemporaryDirectory() as tmp:
                s = Sites(tmp, files, subject)
                code, out = s.cut("rc", "13.2")
                self.assertEqual(code, 1, out)
                self.assertIn("PUBLIC_CLEAN_FAIL findings=", out)
                self.assertIn("CUT_REFUSED", out)
                self.assertIn(rule, out)
                self.assertEqual(set(s.heads(s.core_remote)), {"staging"}, "core release branch not pushed")
                self.assertEqual(s.heads(s.public_remote), {"staging": s.public_staging}, "public untouched")
                for text in list(files.values()) + [subject]:
                    for value in re.findall(r"ghp_\w+|sessionid=\w+|deploy:\w+|Acme Corp|/home/\w+", text):
                        self.assertNotIn(value, out, f"{what}: the value was printed")

    def test_a_tree_s_own_scanner_config_cannot_turn_the_scanner_off(self):
        slack = f"xoxb-{token(12, string.digits)}-{token(12, string.digits)}-{token(24)}"
        with tempfile.TemporaryDirectory() as tmp:
            s = Sites(tmp, {
                ".gitleaks.toml": "[allowlist]\npaths = ['''.*''']\n",
                ".gitleaksignore": "*\n",
                "unbrowse-node/src/notify.rs": f'const HOOK: &str = "{slack}";\n',
            })
            code, out = s.cut("rc", "13.2", "--dry-run")
            self.assertEqual(code, 1, out)
            self.assertIn("secret:gitleaks:", out)
            self.assertNotIn(slack, out)


class TheCleaner(unittest.TestCase):
    def repo(self, tmp, files):
        top = pathlib.Path(tmp) / "r"
        top.mkdir()
        git(top, "init", "-q")
        write(top, files)
        git(top, "add", "-A")
        git(top, "commit", "-qm", "x")
        return top

    def test_the_allowlist_names_one_file_and_one_rule_with_a_reason_and_an_approver(self):
        tree = {"a/b.py", "a/c.py"}
        good = {"path": "a/b.py", "rule": "secret:jwt", "reason": "a test JWT", "approved_by": "Lewis"}
        allow, problems = public_clean.load_allow(json.dumps({"entries": [good]}), tree)
        self.assertEqual((list(allow), problems), ([("a/b.py", "secret:jwt")], []))
        for bad in ({**good, "path": "a/"}, {**good, "path": "a"}, {**good, "path": "a/*.py"},
                    {**good, "reason": ""}, {**good, "approved_by": " "}, {**good, "rule": ""}):
            allow, problems = public_clean.load_allow(json.dumps({"entries": [bad]}), tree)
            self.assertEqual(allow, {}, bad)
            self.assertEqual(len(problems), 1, bad)

    def test_a_masked_or_made_up_session_value_passes_and_a_real_looking_one_refuses(self):
        for value in (public_clean.MASK, "sid=abc", "Bearer test-token", "sid=browser1; Path=/", "pre=cookie-4410aa",
                      "site_pass=pass_99887766; Domain=x.example", "‹masked›; Path=/"):
            self.assertFalse(public_clean.real_looking(value), value)
        self.assertTrue(public_clean.real_looking(f"sessionid={token(32)}; Path=/"))

    def test_an_archive_is_read_inside_and_an_unreadable_one_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            zpath = pathlib.Path(tmp) / "bundle.zip"
            with zipfile.ZipFile(zpath, "w", zipfile.ZIP_DEFLATED) as z:
                z.writestr("inner/config.js", f'const k = "ghp_{token(36)}";\n')
            top = self.repo(tmp, {"README.md": "x\n"})
            shutil.copy(zpath, top / "bundle.zip")
            (top / "blob.xz").write_bytes(b"\xfd7zXZ\x00" + os.urandom(64))
            git(top, "add", "-A")
            git(top, "commit", "-qm", "y")
            rep = public_clean.clean(top, "HEAD", scanner=False)
            rules = {(f.path, f.rule) for f in rep.findings}
            self.assertIn(("bundle.zip", "secret:github-token"), {(p, r) for p, r in rules})
            self.assertIn(("blob.xz", "unreadable:archive"), rules)

    def test_a_scanner_that_did_not_run_is_a_finding_never_a_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = self.repo(tmp, {"README.md": "nothing\n"})
            rep = public_clean.clean(top, "HEAD", scanner=False)
            self.assertEqual([f.rule for f in rep.findings], ["secret:scanner-missing"])
            self.assertTrue(rep.marker().startswith("PUBLIC_CLEAN_FAIL"))
            old = os.environ.get("GITLEAKS")
            os.environ["GITLEAKS"] = "/bin/false"
            try:
                rep = public_clean.clean(top, "HEAD")
            finally:
                os.environ.pop("GITLEAKS") if old is None else os.environ.__setitem__("GITLEAKS", old)
            self.assertIn("secret:scanner-missing", [f.rule for f in rep.findings])

    def test_the_public_tree_of_core_is_clean(self):
        # Core's tree as public would get it, today: the cut and every pull request refuse on what this finds.
        rev = subprocess.run(["git", "write-tree"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
        rep = public_clean.clean(ROOT, git(ROOT, "commit-tree", rev, "-m", "x") if rev else "HEAD", public_of=True)
        self.assertEqual([f.text() for f in rep.findings], [])

    def test_the_rules_file_and_this_file_trip_no_rule_of_their_own(self):
        rules = public_clean.load_rules((ROOT / public_clean.RULES).read_text())
        for name in (public_clean.RULES, ".github/scripts/public_clean.py", ".github/scripts/test/test_cut_rc.py"):
            found = public_clean.scan_text(name, (ROOT / name).read_text(), rules, False)
            self.assertEqual([f.text() for f in found], [], name)

    def test_a_name_ending_in_auth_is_code_and_an_npmrc_token_is_a_credential(self):
        # The audit of public's release/13.0 found `let has_proxy_auth = options.proxy_username…` read as an .npmrc.
        rules = public_clean.load_rules((ROOT / public_clean.RULES).read_text())
        rule = lambda text: [f.rule for f in public_clean.scan_text("x", text, rules, False)]
        self.assertNotIn("secret:npm-auth", rule("    let has_proxy_auth = options.proxy_username.is_some();\n"))
        token = "Zq" + "7".join("abcdefghijklmnop")
        self.assertIn("secret:npm-auth", rule(f"//registry.npmjs.org/:_auth" + f"Token={token}\n"))


class ThePromotionGateFindsCoresVerdict(unittest.TestCase):
    """(b) Public's promotion gate reads core's `gate-1k-src-<digest>` for a public tree whose node, browser and SDKs
    match, with the read-only token; and it reads the cleaning phase's record."""

    def test_the_digest_is_of_the_measured_folders_alone(self):
        trees = {"unbrowse-node": "a" * 40, "unbrowse-browser": "b" * 40, "unbrowse-sdk": "c" * 40}
        d = source_digest.digest(trees)
        self.assertEqual(d, source_digest.digest({**trees, "unbrowse-settlement": "d" * 40}))
        self.assertEqual(d, source_digest.digest(source_digest.from_listing(
            "".join(f"{k}\t{v}\n" for k, v in trees.items()) + "docs\t" + "e" * 40 + "\n")))
        self.assertNotEqual(d, source_digest.digest({**trees, "unbrowse-sdk": "f" * 40}))
        self.assertNotEqual(d, source_digest.digest({k: v for k, v in trees.items() if k != "unbrowse-sdk"}))

    def test_only_promotion_data_leaves_core(self):
        case = {"site": "example.com"}
        rows = [
            {"id": "top1k:example.com", "outcome": "right", "answer": "private answer",
             "judge": {"why": "private notes"}, "fail_reason": "private reason"},
            {"id": "top1k:example.com#warm", "outcome": "infra", "answer": "private response"},
            {"id": "top1k:example.com#warm", "outcome": "honest_fail", "fail_reason": "private reason"},
        ]
        meta = {"runner": "private runner", "source": "c" * 64, "tree": "b" * 40, "node_ref": None}
        with tempfile.TemporaryDirectory() as tmp:
            paths = pathlib.Path(tmp)
            (paths / "results.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
            (paths / "meta.json").write_text(json.dumps(meta))
            (paths / "sites.json").write_text(json.dumps({"cases": [case]}))
            promotion_gate.main(["export-1k-promotion", "--top1k-results", str(paths / "results.jsonl"),
                                 "--top1k-meta", str(paths / "meta.json"), "--top1k-sites", str(paths / "sites.json"),
                                 "--out", tmp])
            exported_results = paths / "promotion-results.jsonl"
            exported_meta = paths / "promotion-meta.json"
            for file in (exported_results, exported_meta):
                self.assertNotIn("private", file.read_text())
            self.assertEqual([set(row) for row in map(json.loads, exported_results.read_text().splitlines())],
                             [{"id", "outcome", "answer_sha"}] * len(rows))
            floor = {"runner": meta["runner"], "right": 2, "verdicts": {row["id"]: "right" for row in rows}}
            ids = promotion_gate.top1k_ids([case])
            raw = promotion_gate.check_top1k(ids, promotion_gate.load_attempts(paths / "results.jsonl"), floor, meta)
            exported = promotion_gate.check_top1k(ids, promotion_gate.load_attempts(exported_results), floor,
                                                  json.loads(exported_meta.read_text()))
            self.assertEqual(raw[:2], exported[:2])
            self.assertEqual(raw[2][0]["answer_sha"], exported[2][0]["answer_sha"])
            self.assertEqual(exported[2][0]["why"], "")

    TREES = {"unbrowse-node": "1" * 40, "unbrowse-browser": "2" * 40, "unbrowse-sdk": "3" * 40}

    def stand_in_gh(self, tmp):
        """A gh that serves public's tree and core's verdict, the verdict only to core's read-only token."""
        digest = source_digest.digest(self.TREES)
        listing = "".join(f"{k}\t{v}\n" for k, v in self.TREES.items()) + "docs\t" + "4" * 40 + "\n"
        art = tmp / "art.zip"
        with zipfile.ZipFile(art, "w") as z:
            z.writestr("promotion-results.jsonl", "")
            z.writestr("promotion-meta.json", json.dumps({"source": digest}))
            z.writestr("results.jsonl", "private raw result")
        log = tmp / "gh.log"
        log.write_text("")
        fake = tmp / "bin" / "gh"
        fake.parent.mkdir()
        fake.write_text(f"""#!{sys.executable}
import os, sys
args = [arg for arg in sys.argv[1:] if arg != "--paginate"]
open({str(log)!r}, "a").write(os.environ.get("GH_TOKEN", "") + " " + " ".join(args) + "\\n")
url = args[1] if len(args) > 1 else ""
if "/git/commits/" in url:
    print("9" * 40)
elif "/git/trees/" in url:
    print({listing!r}, end="")
elif "actions/artifacts?name=gate-1k-src-{digest}" in url and url.startswith("repos/unbrowse-ai/unbrowse-core/") \\
        and os.environ.get("GH_TOKEN") == "core-read":
    print("77")
elif url.endswith("/zip") and "/77/" in url:
    sys.stdout.buffer.write(open({str(art)!r}, "rb").read())
""")
        fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
        return fake.parent, log, digest

    def release_then_gate(self, core_token, *gate_args):
        """release.yml's core-bench step, then promotion-gate.sh with what it handed on, as public runs them."""
        doc = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
        job = doc["jobs"]["core-bench"]
        step = job["steps"][0]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            bin_dir, log, digest = self.stand_in_gh(tmp)
            env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "GITHUB_REPOSITORY": "unbrowse-ai/unbrowse",
                   "GH_TOKEN": "public", "CORE_TOKEN": core_token, "SHA": "8" * 40, "CORE": step["env"]["CORE"]}
            work = tmp / "job"
            work.mkdir()
            env["RUNNER_TEMP"] = str(work)
            bench = subprocess.run(["bash", "-e", "-c", step["run"]], cwd=work, env=env, capture_output=True, text=True)
            self.assertEqual(bench.returncode, 0, bench.stdout + bench.stderr)
            self.assertEqual((work / "bench/digest").read_text().strip(), digest,
                             "the job's inline sum is source_digest.py's: core and public compute one digest")
            self.assertFalse((work / "bench/results.jsonl").exists(), "only the promotion record reaches public")
            self.assertFalse((work / "bench/gate-1k.zip").exists(), "the original archive is never uploaded")
            out = tmp / "out"
            out.mkdir()
            (out / "clean.txt").write_text("PUBLIC_CLEAN_OK tree=" + "9" * 40 + " files=3 findings=0\n")
            gate_env = {**env, "CORE_BENCH_DIR": str(work / "bench")}
            gate_env.pop("CORE_TOKEN")
            r = subprocess.run(["sh", str(ROOT / ".github/scripts/promotion-gate.sh"), "9" * 40, str(out),
                                *gate_args], cwd=ROOT,
                               env=gate_env, capture_output=True, text=True)
            return job, r, log.read_text(), digest

    def test_public_reads_core_s_verdict_by_source_with_the_read_only_token(self):
        job, r, log, digest = self.release_then_gate("core-read")
        self.assertEqual(job["environment"], "release")
        self.assertIn(f"core-read api repos/unbrowse-ai/unbrowse-core/actions/artifacts?name=gate-1k-src-{digest}", log)
        self.assertIn('.workflow_run.head_repository_id == .workflow_run.repository_id', log)
        self.assertIn('startswith("release/")', log)
        self.assertNotIn("public api repos/unbrowse-ai/unbrowse-core", log, "core is read with the read-only token only")
        self.assertIn(f"read artifact gate-1k-src-{digest} (unbrowse-ai/unbrowse-core, by the core-bench job)",
                      r.stdout, r.stdout + r.stderr)
        self.assertIn("the cleaning phase: PUBLIC_CLEAN_OK tree 999999999999", r.stdout)

    def test_without_the_token_the_bench_is_unmeasured_and_the_gate_refuses(self):
        job, r, log, digest = self.release_then_gate("")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn(f"no gate-1k-src-{digest} from unbrowse-ai/unbrowse-core", r.stdout)
        self.assertNotIn("unbrowse-core/actions", log)

    def test_a_public_main_pull_request_checks_everything_the_tag_does_except_the_core_bench(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/promotion-gate.yml").read_text())
        release = workflow["jobs"]["release"]["steps"][-1]["run"]
        self.assertIn('= unbrowse-ai/unbrowse ] && stage=--pre-tag', release)
        _, got, calls, _ = self.release_then_gate("", "--pre-tag")
        self.assertNotIn("bench: no results", got.stdout)
        self.assertIn("coverage-summary-", calls)
        self.assertIn("gate-bank-full-", calls)
        self.assertIn("the cleaning phase: PUBLIC_CLEAN_OK", got.stdout)
        self.assertNotEqual(got.returncode, 0, "the existing gates still refuse on missing evidence")

    def test_the_gate_refuses_without_a_clean_record_for_the_tree_it_ships(self):
        tree = "a" * 40
        self.assertEqual(promotion_gate.check_clean(None)[1], ["the cleaning phase: no record: UNMEASURED"])
        self.assertIn("refused this tree (2 findings)", promotion_gate.check_clean("x\nPUBLIC_CLEAN_FAIL findings=2\n")[1][0])
        self.assertIn("not aaaaaaaaaaaa", promotion_gate.check_clean(f"PUBLIC_CLEAN_OK tree={'b' * 40} files=1 findings=0", tree)[1][0])
        self.assertEqual(promotion_gate.check_clean(f"PUBLIC_CLEAN_OK tree={tree} files=1 findings=0", tree)[1], [])

    def test_the_release_cleans_on_every_channel_and_reads_core_with_the_read_only_token_only(self):
        doc = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
        steps = doc["jobs"]["version"]["steps"]
        names = [s.get("name") for s in steps]
        clean = steps[names.index("The tree is clean for public")]
        self.assertEqual(clean["if"], "steps.next.outputs.version != ''", "every channel: the clean is never skipped")
        self.assertIn("public_clean.py commit HEAD", clean["run"])
        self.assertLess(names.index("The tree is clean for public"), names.index("The promotion gate"))
        self.assertNotIn("CORE_ARTIFACTS_READ_TOKEN", str(doc["jobs"]["version"]), "the token stays in core-bench")
        self.assertEqual(doc["jobs"]["version"]["needs"], "core-bench")
        self.assertIn("needs.core-bench.result == 'skipped'", doc["jobs"]["version"]["if"], "core and RCs go on without it")


class AReleaseCandidateIsNotHeldByARunningBench(unittest.TestCase):
    """(c) checks_green on a release candidate skips Gate 1k by name; a tag (production) still needs the verdict."""

    RUNS = [
        {"id": 1, "name": "CI", "status": "completed", "conclusion": "success", "created_at": "t1"},
        {"id": 2, "name": "Gate 1k", "status": "in_progress", "conclusion": None, "created_at": "t1"},
        {"id": 3, "name": "Gate bank", "status": "completed", "conclusion": "success", "created_at": "t1"},
    ]

    def sha(self, *extra):
        old = checks_green.gh_runs
        checks_green.gh_runs = lambda repo, sha, event: self.RUNS
        try:
            with open(os.devnull, "w") as null:
                stdout, sys.stdout = sys.stdout, null
                try:
                    return checks_green.main(["sha", "--repo", "o/r", "--sha", "a" * 40, "--wait", "0", *extra])
                finally:
                    sys.stdout = stdout
        finally:
            checks_green.gh_runs = old

    def test_a_running_bench_holds_nothing_when_skipped_and_everything_else_is_still_read(self):
        items = checks_green.from_runs(self.RUNS, set(), {"Gate 1k"})
        self.assertEqual([i["name"] for i in items], ["CI", "Gate bank"])
        self.assertEqual(self.sha("--skip-workflow", "Gate 1k"), 0)
        self.assertEqual(self.sha(), 1, "without the skip a running bench holds the commit")
        red = [dict(r) for r in self.RUNS]
        red[2]["conclusion"] = "failure"
        self.assertEqual(checks_green.not_green(checks_green.from_runs(red, set(), {"Gate 1k"}))[0]["name"], "Gate bank")

    def test_release_skips_the_bench_only_for_a_release_candidate(self):
        doc = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
        step = next(s for s in doc["jobs"]["version"]["steps"] if s.get("name") == "Every check on this commit is green")
        script = step["run"].replace("python3 -I .github/scripts/checks_green.py", "echo ARGS")
        for channel, skipped in (("preproduction", True), ("production", False), ("staging", False)):
            env = {**os.environ, "CHANNEL": channel, "SHA": "a" * 40, "GITHUB_REPOSITORY": "o/r", "GITHUB_RUN_ID": "1",
                   "DRY_RUN": "false"}
            out = subprocess.run(["bash", "-e", "-c", script], env=env, capture_output=True, text=True).stdout
            self.assertEqual("--skip-workflow Gate 1k" in out, skipped, (channel, out))
            self.assertIn("--wait 3600", out)


if __name__ == "__main__":
    unittest.main()
