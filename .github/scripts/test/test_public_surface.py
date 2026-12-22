"""The public repository (unbrowse-ai/unbrowse) gets this tree, minus .github/public-tree-exclude, made by
.github/scripts/public_tree.py (public-sync.yml runs it on every push to staging). Nothing in it may name a client, a
person's home folder or the owner's Cloudflare account (23 Nov 2026: public main carried a client's worker name in
.deploy/soak.mjs, a client repo in AGENTS.md, /Users/<owner> and the account's workers.dev subdomain), the internal docs
stay out of it (Lewis, 27 Nov 2026: "scrub public repo on CI for unnecessary docs like REQUIREMENTS.md"), and no
public file links to one of them.

Runner labels (the Deck pool's and the Mac's) are not listed: workflows select runners by them, and renaming them means
registering the runners again."""
import importlib.util
import json
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("public_tree", ROOT / ".github/scripts/public_tree.py")
public_tree = importlib.util.module_from_spec(spec)
spec.loader.exec_module(public_tree)


def git(cwd, *args):
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True)


def repo(top, files):
    top.mkdir(parents=True)
    git(top, "init", "-q")
    for name, text in files.items():
        (top / name).parent.mkdir(parents=True, exist_ok=True)
        (top / name).write_text(text)
    git(top, "add", "-A")
    return top


class PublicSurface(unittest.TestCase):
    def test_the_public_tree_names_no_client_home_folder_or_account_and_links_nowhere_it_leaves_out(self):
        found = public_tree.problems(ROOT)
        self.assertEqual(found, [], "\n" + "\n".join(found))

    def test_the_internal_ledgers_and_process_docs_stay_out(self):
        files = set(public_tree.public_files(ROOT))
        for name in ("docs/REQUIREMENTS.md", "docs/CI-AGENTS.md", "docs/spec-status/part-1.md",
                     "unbrowse-settlement/README.md", ".github/workflows/public-sync.yml"):
            self.assertNotIn(name, files)
        # What public CI reads stays: test_release_order.py, engine_is_general.rs, promotion_gate.py.
        expected = ["docs/GENERALITY.md", "docs/COVERAGE-EXCLUSIONS.md", "README.md"]
        if (ROOT / "docs/OPERATIONS.md").is_file():
            expected.insert(0, "docs/OPERATIONS.md")
        for name in expected:
            self.assertIn(name, files)

    def test_a_link_to_a_path_left_out_is_refused_and_one_elsewhere_is_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-exclude": "# a comment\ndocs/LEDGER.md\nprivate/\n",
                "docs/LEDGER.md": "rows",
                "docs/README.md": "[ledger](LEDGER.md#row) and [a\nfolder](../private/x.md) and "
                                  "[ok](GUIDE.md) and [site](https://example.com/LEDGER.md)\n[ref]: ./LEDGER.md\n",
                "docs/GUIDE.md": "plain `docs/LEDGER.md` mention is not a link",
                "private/x.md": "x",
            })
            self.assertEqual(public_tree.links_out(top, public_tree.public_files(top)), [
                "docs/README.md:1: links to docs/LEDGER.md, which the public tree leaves out",
                "docs/README.md:2: links to private/x.md, which the public tree leaves out",
                "docs/README.md:3: links to docs/LEDGER.md, which the public tree leaves out",
            ])

    def test_a_link_spelled_as_github_renders_it_still_names_the_path_it_leaves_out(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-exclude": "docs/LEDGER.md\n",
                "docs/LEDGER.md": "rows",
                "docs/NOTES.MD": "[ledger](LEDGER.md)\n",
                "docs/README.md": "[plain](LEDGER.md?plain=1)\n[titled](LEDGER.md 'the ledger')\n"
                                  "[encoded](LEDGER%2Emd)\n[ok](GUIDE.md?plain=1)\n[ref]: <LEDGER.md>\n",
            })
            self.assertEqual(public_tree.links_out(top, public_tree.public_files(top)), [
                "docs/NOTES.MD:1: links to docs/LEDGER.md, which the public tree leaves out",
                "docs/README.md:1: links to docs/LEDGER.md, which the public tree leaves out",
                "docs/README.md:2: links to docs/LEDGER.md, which the public tree leaves out",
                "docs/README.md:3: links to docs/LEDGER.md, which the public tree leaves out",
                "docs/README.md:5: links to docs/LEDGER.md, which the public tree leaves out",
            ])

    def test_a_forbidden_name_is_found_wherever_it_sits(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "# names\nacme ?corp\ta client's name\n/home/someone\ta home folder\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                ".deploy/soak.mjs": "const w = 'acmecorp-worker';\n",
                ".github/scripts/test/test_x.py": "HOME = '/home/someone/work'\n",
                "README.md": "nothing here\n",
            })
            found = public_tree.names_found(top, public_tree.public_files(top))
            self.assertEqual(found, [".deploy/soak.mjs:1: a client's name (acmecorp)",
                                     ".github/scripts/test/test_x.py:1: a home folder (/home/someone)"])
            self.assertEqual(public_tree.problems(top), found)

    def test_a_symlinks_target_is_checked_like_the_text_it_publishes(self):
        # A sync copies a link as a link, so its target string is what goes public; git stores only that string,
        # and the file it points at is never read (secret_scan.py reads a link the same way).
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acme ?corp\ta client's name\n/home/someone\ta home folder\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                "README.md": "nothing here\n",
                "docs/GUIDE.md": "plain\n",
            })
            (top / "client-link").symlink_to("/home/someone/acmecorp-work")
            (top / "guide-link").symlink_to("docs/GUIDE.md")
            git(top, "add", "-A")
            found = public_tree.names_found(top, public_tree.public_files(top))
            self.assertEqual(found, ["client-link:1: a home folder (/home/someone)"])
            self.assertEqual(public_tree.problems(top), found)

    def test_a_forbidden_name_in_a_file_name_is_found_even_when_the_file_is_clean(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acme ?corp\ta client's name\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                "docs/acmecorp-notes.md": "nothing here\n",
                "README.md": "nothing here\n",
            })
            self.assertEqual(public_tree.names_found(top, public_tree.public_files(top)),
                             ["docs/acmecorp-notes.md: a client's name in the file name (acmecorp)"])

    def test_the_names_to_keep_out_are_never_in_the_public_tree_themselves(self):
        # 27 Nov 2026: the list sat in public_tree.py and its test, and a sync pull request published it.
        self.assertIn(".github/public-tree-forbidden", public_tree.excluded(ROOT))
        # This test runs in both repositories (public-sync.yml copies it): core holds the list and checks with it; the
        # public tree, where core's check already ran, must not hold it (public CI 46116243223, 28 Nov 2026).
        # A checkout that tracks a path the public tree leaves out is core.
        if any(public_tree.under(n, public_tree.excluded(ROOT)) for n in public_tree.tracked(ROOT)):
            self.assertTrue(public_tree.forbidden(ROOT), "core holds the list, so the check reads names")
        else:
            self.assertFalse((ROOT / ".github/public-tree-forbidden").exists(), "the public tree holds the list")
        for name in (".github/scripts/public_tree.py", ".github/scripts/test/test_public_surface.py"):
            text = (ROOT / name).read_text()
            for pattern in public_tree.forbidden(ROOT):
                self.assertIsNone(public_tree.re.search(pattern, text, public_tree.re.IGNORECASE), (name, pattern))
        with tempfile.TemporaryDirectory() as tmp:
            listed = repo(pathlib.Path(tmp) / "a", {".github/public-tree-forbidden": "x\ty\n"})
            self.assertIn("would go public", public_tree.list_kept_private(listed)[0])
            missing = repo(pathlib.Path(tmp) / "b", {"README.md": "x"})
            self.assertIn("no name was checked", public_tree.list_kept_private(missing)[0])
            public = repo(pathlib.Path(tmp) / "c", {".github/public-tree-exclude": ".github/public-tree-forbidden\n"})
            self.assertEqual(public_tree.list_kept_private(public), [])

    def test_a_sync_replaces_the_public_tree_keeps_what_public_owns_and_leaves_out_the_excluded(self):
        with tempfile.TemporaryDirectory() as tmp:
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-exclude": "docs/REQUIREMENTS.md\nunbrowse-settlement/\n",
                ".github/public-tree-keep": "CHANGELOG.md\n.github/promotion-waivers\n",
                "README.md": "new readme",
                "docs/REQUIREMENTS.md": "ledger",
                "unbrowse-settlement/src/Pool.sol": "contract",
                "CHANGELOG.md": "core's changelog, never public's",
            })
            (core / "bin").mkdir()
            (core / "bin/run").write_text("#!/bin/sh\n")
            (core / "bin/run").chmod(0o755)
            (core / "link").symlink_to("README.md")
            git(core, "add", "-A")
            public = repo(pathlib.Path(tmp) / "public", {
                "README.md": "old readme",
                "docs/REQUIREMENTS.md": "a ledger an earlier sync let through",
                "stale.yml": "a workflow core deleted",
                "CHANGELOG.md": "public's release notes",
                ".github/promotion-waivers": "13.1.0 coverage",
            })
            written, removed = public_tree.sync(core, public)
            self.assertEqual(sorted(removed), ["docs/REQUIREMENTS.md", "stale.yml"])
            self.assertEqual((public / "README.md").read_text(), "new readme")
            self.assertEqual((public / "CHANGELOG.md").read_text(), "public's release notes")
            self.assertEqual((public / ".github/promotion-waivers").read_text(), "13.1.0 coverage")
            self.assertFalse((public / "unbrowse-settlement").exists())
            self.assertTrue((public / "link").is_symlink())
            self.assertTrue((public / "bin/run").stat().st_mode & 0o100)
            staged = subprocess.run(["git", "ls-files"], cwd=public, capture_output=True, text=True, check=True).stdout
            self.assertEqual(sorted(staged.split()), sorted([
                ".github/promotion-waivers", ".github/public-tree-exclude", ".github/public-tree-keep", "CHANGELOG.md",
                "README.md", "bin/run", "link"]))

    def test_the_report_names_public_s_own_changes_a_sync_replaces_and_not_what_came_from_core(self):
        with tempfile.TemporaryDirectory() as tmp:
            ident = ["-c", "user.name=t", "-c", "user.email=t@t"]
            core = repo(pathlib.Path(tmp) / "core", {"a.md": "old a", "b.md": "old b", "c.md": "c"})
            git(core, *ident, "commit", "-q", "-m", "an earlier core")
            (core / "a.md").write_text("new a")
            (core / "b.md").write_text("new b")
            git(core, *ident, "commit", "-qam", "core moves on")
            # Public's a.md is core's earlier bytes, under a title that says nothing of a sync; b.md is public's own fix.
            public = repo(pathlib.Path(tmp) / "public", {"a.md": "old a", "b.md": "public's fix", "gone.md": "x"})
            git(public, *ident, "commit", "-q", "-m", "feat: Unbrowse 13 (#198)")
            (public / "b.md").write_text("public's fix, again")
            git(public, *ident, "commit", "-qam", "fix(qa): use the grant date (#230)")
            _, removed = public_tree.sync(core, public)
            body = public_tree.report(core, public, "abc123", removed)
            self.assertIn("- b.md: fix(qa): use the grant date (#230)", body)
            self.assertNotIn("- a.md", body)
            self.assertIn("- gone.md: feat: Unbrowse 13 (#198)", body)
            self.assertIn("- `gone.md`", body)
            self.assertIn("4 files change: 1 added, 2 changed, 1 removed.", body)

    def test_the_sync_refuses_and_copies_nothing_when_the_tree_has_a_problem(self):
        with tempfile.TemporaryDirectory() as tmp:
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "/home/someone\ta home folder\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                "a.md": "see /home/someone/x",
            })
            public = repo(pathlib.Path(tmp) / "public", {"b.md": "kept"})
            old = public_tree.ROOT
            public_tree.ROOT = core
            try:
                self.assertEqual(public_tree.main(["sync", "--dest", str(public)]), 1)
            finally:
                public_tree.ROOT = old
            self.assertEqual((public / "b.md").read_text(), "kept")
            self.assertFalse((public / "a.md").exists())


    def test_attributions_ledger_validates_schema_canonical_emails_prs_paths_and_forbidden(self):
        # The repository's own ledger passes cleanly and covers all 6 external contributors / 246 PRs.
        self.assertEqual(public_tree.attributions_invalid(ROOT), [])
        doc = public_tree.load_attributions(ROOT)
        self.assertIsNotNone(doc)
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["public_repo"], "unbrowse-ai/unbrowse")
        self.assertEqual(len(doc["contributors"]), 6)
        self.assertEqual(sum(len(e["prs"]) for e in doc["attributions"]), 246)

        with tempfile.TemporaryDirectory() as tmp:
            bad = {
                "schema_version": 2,
                "public_repo": "not-a-repo",
                "contributors": {
                    "alice": {
                        "github_id": 1001,
                        "name": "alice",
                        "email": "alice@example.test",
                    },
                    "lekt9": {
                        "github_id": 3887946,
                        "name": "lekt9",
                        "email": "3887946+lekt9@users.noreply.github.com",
                    },
                    "dependabot": {
                        "github_id": 49699333,
                        "name": "dependabot",
                        "email": "49699333+dependabot@users.noreply.github.com",
                    },
                },
                "attributions": [
                    {
                        "contributor": "alice",
                        "prs": [10, 5, 10],
                        "paths": ["/abs.py", "docs/REQUIREMENTS.md", "secret/acmecorp.txt"],
                    },
                ],
            }
            top = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client's name\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\ndocs/REQUIREMENTS.md\n",
                ".github/public-attributions.json": json.dumps(bad) + "\n",
            })
            errs = public_tree.attributions_invalid(top)
            joined = "\n".join(errs)
            self.assertIn("schema_version must be 1", joined)
            self.assertIn("public_repo", joined)
            self.assertIn("1001+alice@users.noreply.github.com", joined)
            self.assertIn("contributor 'lekt9' must not be an internal maintainer, AI tool, or bot", joined)
            self.assertIn("contributor 'dependabot' must not be an internal maintainer, AI tool, or bot", joined)
            self.assertIn("prs must be unique and sorted ascending", joined)
            self.assertIn("invalid relative POSIX path '/abs.py'", joined)
            self.assertIn("matches .github/public-tree-exclude", joined)
            self.assertIn("acmecorp", joined)
            # Wired into problems(root)
            self.assertTrue(any("schema_version must be 1" in p for p in public_tree.problems(top)))
            # Direct harvest_attributions() also fails closed on invalid ledgers (no personal email bypass).
            with self.assertRaises(ValueError):
                public_tree.harvest_attributions(top, include_ledger=True)

    def test_harvest_attributions_filters_internal_and_bots_and_canonicalizes_identities(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = {
                "schema_version": 1,
                "public_repo": "unbrowse-ai/unbrowse",
                "contributors": {
                    "alice": {
                        "github_id": 1001,
                        "name": "alice",
                        "email": "1001+alice@users.noreply.github.com",
                    },
                    "bob": {
                        "github_id": 2002,
                        "name": "bob",
                        "email": "2002+bob@users.noreply.github.com",
                    },
                    "carol": {
                        "github_id": 3003,
                        "name": "carol",
                        "email": "3003+carol@users.noreply.github.com",
                    },
                },
                "attributions": [
                    {"contributor": "alice", "prs": [101], "paths": ["a.py"]},
                    {"contributor": "bob", "prs": [202], "paths": ["b.py"]},
                    {"contributor": "carol", "prs": [303], "paths": ["c.py"]},
                ],
            }
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                ".github/public-attributions.json": json.dumps(ledger) + "\n",
                "base.txt": "base\n",
                "c.py": "c0\n",
            })
            internal = ["-c", "user.name=lekt9", "-c", "user.email=maintainer@example.test"]
            git(core, *internal, "commit", "-q", "-m", "base commit")
            base_sha = subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=core, capture_output=True, text=True, check=True
            ).stdout.strip()

            # External author using personal email gets canonicalized; bot/internal/local trailers stripped.
            # Unknown personal email (jane@company.com) and foreign Public-PR repo are dropped (fail closed).
            (core / "a.py").write_text("a1\n")
            git(core, "add", "a.py")
            git(core, "-c", "user.name=alice", "-c", "user.email=alice@example.test", "commit", "-q", "-m",
                "fix(a): external patch\n\n"
                "Co-authored-by: lekt8 <co-maintainer@example.test>\n"
                "Co-authored-by: Claude <noreply@anthropic.com>\n"
                "Co-authored-by: dependabot[bot] <1+dependabot[bot]@users.noreply.github.com>\n"
                "Co-authored-by: dev <dev@workstation.local>\n"
                "Co-authored-by: local <me@host.localhost>\n"
                "Co-authored-by: unbrowse-sync <unbrowse-sync@users.noreply.github.com>\n"
                "Co-authored-by: Jane Doe <jane@company.example>\n"
                "Public-PR: unbrowse-ai/unbrowse#101\n"
                "Public-PR: other/repo#202\n")

            # Internal commit with Public-PR matching bob in ledger
            (core / "b.py").write_text("b1\n")
            git(core, "add", "b.py")
            git(core, *internal, "commit", "-q", "-m", "port: bob fix\n\nPublic-PR: unbrowse-ai/unbrowse#202\n")

            # Update ledger with core_commits for carol on a third commit
            (core / "c.py").write_text("c1\n")
            git(core, "add", "c.py")
            git(core, *internal, "commit", "-q", "-m", "internal touch on c")
            c_sha = subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=core, capture_output=True, text=True, check=True
            ).stdout.strip()

            res_no_ledger = public_tree.harvest_attributions(core, source="HEAD", since=base_sha, include_ledger=False)
            self.assertEqual(res_no_ledger["trailers"], [
                "Co-authored-by: alice <1001+alice@users.noreply.github.com>",
                "Co-authored-by: bob <2002+bob@users.noreply.github.com>",
                "Public-PR: unbrowse-ai/unbrowse#101",
                "Public-PR: unbrowse-ai/unbrowse#202",
            ])
            # Unknown personal email must never leak into trailers or contributor list
            self.assertNotIn("jane@company.example", "\n".join(res_no_ledger["trailers"]))
            self.assertFalse(any(c.get("login") == "jane" for c in res_no_ledger["contributors"]))
            # Foreign Public-PR repo ignored
            with self.assertRaises(ValueError):
                public_tree.harvest_attributions(core, source="nonexistent-ref", since=base_sha)

            # With include_ledger=True, carol is also matched via changed path c.py
            res_with_ledger = public_tree.harvest_attributions(core, source="HEAD", since=base_sha, include_ledger=True)
            self.assertIn("Co-authored-by: carol <3003+carol@users.noreply.github.com>", res_with_ledger["trailers"])
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#303", res_with_ledger["trailers"])

            # Also verify core_commits matching without include_ledger
            ledger["attributions"][2]["core_commits"] = [c_sha]
            (core / ".github/public-attributions.json").write_text(json.dumps(ledger) + "\n")
            res_core_commit = public_tree.harvest_attributions(core, source="HEAD", since=base_sha, include_ledger=False)
            self.assertIn("Co-authored-by: carol <3003+carol@users.noreply.github.com>", res_core_commit["trailers"])
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#303", res_core_commit["trailers"])

    def test_sync_writes_trailers_file_and_report_acknowledgments_caps_at_ten_prs(self):
        with tempfile.TemporaryDirectory() as tmp:
            many_prs = list(range(10, 23))  # 13 PRs -> shows first 10 + "… (+3 more)"
            ledger = {
                "schema_version": 1,
                "public_repo": "unbrowse-ai/unbrowse",
                "contributors": {
                    "prolific": {
                        "github_id": 4004,
                        "name": "prolific",
                        "email": "4004+prolific@users.noreply.github.com",
                    },
                },
                "attributions": [
                    {"contributor": "prolific", "prs": many_prs, "paths": ["feature.py"]},
                ],
            }
            ident = ["-c", "user.name=lekt9", "-c", "user.email=maintainer@example.test"]
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                ".github/public-attributions.json": json.dumps(ledger) + "\n",
                "feature.py": "v1\n",
            })
            git(core, *ident, "commit", "-q", "-m", "initial")
            public = repo(pathlib.Path(tmp) / "public", {"feature.py": "v0\n"})
            git(public, *ident, "commit", "-q", "-m", "old public")

            trailers_out = pathlib.Path(tmp) / "trailers.txt"
            report_out = pathlib.Path(tmp) / "report.md"
            old = public_tree.ROOT
            public_tree.ROOT = core
            try:
                rc = public_tree.main([
                    "sync", "--dest", str(public), "--source", "HEAD",
                    "--include-ledger", "--trailers-file", str(trailers_out),
                    "--report", str(report_out),
                ])
                self.assertEqual(rc, 0)
                t_out = pathlib.Path(tmp) / "sub_trailers.txt"
                rc2 = public_tree.main(["trailers", "--dest", str(public), "--include-ledger", "--out", str(t_out)])
                self.assertEqual(rc2, 0)
            finally:
                public_tree.ROOT = old

            t_text = trailers_out.read_text(encoding="utf-8")
            self.assertEqual(t_text, t_out.read_text(encoding="utf-8"))
            self.assertIn("Co-authored-by: prolific <4004+prolific@users.noreply.github.com>", t_text)
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#22", t_text)

            r_text = report_out.read_text(encoding="utf-8")
            self.assertIn("## Contributor Acknowledgments", r_text)
            self.assertIn(
                "- @prolific (#10, #11, #12, #13, #14, #15, #16, #17, #18, #19, … (+3 more))",
                r_text,
            )
            # Empty attributions produces None.
            empty_body = public_tree.report(core, public, "HEAD", [], attributions={"contributors": []})
            self.assertIn("## Contributor Acknowledgments\n\nNone.\n", empty_body)

    def test_commit_per_contributor_splits_sole_and_shared_files_with_identical_final_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = {
                "schema_version": 1,
                "public_repo": "unbrowse-ai/unbrowse",
                "contributors": {
                    "alice": {"github_id": 1001, "name": "alice", "email": "1001+alice@users.noreply.github.com"},
                    "bob": {"github_id": 2002, "name": "bob", "email": "2002+bob@users.noreply.github.com"},
                },
                "attributions": [
                    {"contributor": "alice", "prs": [11], "paths": ["alice.py", "shared.py"]},
                    {"contributor": "bob", "prs": [22], "paths": ["bob.py", "shared.py"]},
                ],
            }
            ident = ["-c", "user.name=lekt9", "-c", "user.email=maintainer@example.test"]
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                ".github/public-attributions.json": json.dumps(ledger) + "\n",
                "alice.py": "alice v1\n",
                "bob.py": "bob v1\n",
                "shared.py": "shared v1\n",
                "internal.py": "internal v1\n",
            })
            git(core, *ident, "commit", "-q", "-m", "sync base")

            public = repo(pathlib.Path(tmp) / "public", {
                "alice.py": "old\n",
                "bob.py": "old\n",
                "shared.py": "old\n",
                "internal.py": "old\n",
            })
            git(public, *ident, "commit", "-q", "-m", "public base")

            public_tree.sync(core, public)
            expected_tree = subprocess.run(
                ["git", "write-tree"], cwd=public, capture_output=True, text=True, check=True
            ).stdout.strip()
            attrs = public_tree.harvest_attributions(core, dest=public, source="HEAD", include_ledger=True)
            shas = public_tree.commit_sync(core, public, "sync: unbrowse-core", attributions=attrs, per_contributor=True)

            # 3 commits: alice sole, bob sole, final sync (shared + internal + ledger/exclude)
            self.assertEqual(len(shas), 3)
            actual_tree = subprocess.run(
                ["git", "rev-parse", "HEAD^{tree}"], cwd=public, capture_output=True, text=True, check=True
            ).stdout.strip()
            self.assertEqual(actual_tree, expected_tree)

            def inspect_commit(sha):
                meta = subprocess.run(
                    ["git", "show", "-s", "--format=%an <%ae>\n%B", sha],
                    cwd=public, capture_output=True, text=True, check=True,
                ).stdout
                files = subprocess.run(
                    ["git", "diff-tree", "--no-commit-id", "--name-only", "-r", sha],
                    cwd=public, capture_output=True, text=True, check=True,
                ).stdout.splitlines()
                return meta, sorted(files)

            meta_a, files_a = inspect_commit(shas[0])
            self.assertTrue(meta_a.startswith("alice <1001+alice@users.noreply.github.com>\n"))
            self.assertEqual(files_a, ["alice.py"])
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#11", meta_a)

            meta_b, files_b = inspect_commit(shas[1])
            self.assertTrue(meta_b.startswith("bob <2002+bob@users.noreply.github.com>\n"))
            self.assertEqual(files_b, ["bob.py"])
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#22", meta_b)

            meta_f, files_f = inspect_commit(shas[2])
            self.assertIn("shared.py", files_f)
            self.assertIn("internal.py", files_f)
            self.assertIn("Co-authored-by: alice <1001+alice@users.noreply.github.com>", meta_f)
            self.assertIn("Co-authored-by: bob <2002+bob@users.noreply.github.com>", meta_f)
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#11", meta_f)
            self.assertIn("Public-PR: unbrowse-ai/unbrowse#22", meta_f)

            # Re-running commit_sync on clean index creates zero empty commits
            self.assertEqual(
                public_tree.commit_sync(core, public, "sync: noop", attributions=attrs, per_contributor=True),
                [],
            )

    def test_maintainer_touch_blocks_sole_ownership_and_sync_without_since_skips_old_history(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = {
                "schema_version": 1,
                "public_repo": "unbrowse-ai/unbrowse",
                "contributors": {
                    "alice": {"github_id": 1001, "name": "alice", "email": "1001+alice@users.noreply.github.com"},
                },
                "attributions": [
                    {"contributor": "alice", "prs": [11], "paths": ["alice.py", "mixed.py"]},
                ],
            }
            maint = ["-c", "user.name=lekt9", "-c", "user.email=maintainer@example.test"]
            alice = ["-c", "user.name=alice", "-c", "user.email=1001+alice@users.noreply.github.com"]
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client's name\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                ".github/public-attributions.json": json.dumps(ledger) + "\n",
                "alice.py": "v0\n",
                "mixed.py": "v0\n",
                "old.md": "clean\n",
            })
            # Old historical commit with a forbidden author before base_sha
            git(core, "-c", "user.name=acmecorp-dev", "-c", "user.email=9999+acmecorp-dev@users.noreply.github.com",
                "commit", "-q", "-m", "old unrelated commit")
            base_sha = subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=core, capture_output=True, text=True, check=True
            ).stdout.strip()

            # Alice edits both alice.py and mixed.py
            (core / "alice.py").write_text("v1\n")
            (core / "mixed.py").write_text("v1\n")
            git(core, "add", "alice.py", "mixed.py")
            git(core, *alice, "commit", "-q", "-m", "fix: alice edits\n\nPublic-PR: unbrowse-ai/unbrowse#11\n")

            # Maintainer also edits mixed.py in the same sync window -> mixed.py is NOT sole-owned by alice!
            (core / "mixed.py").write_text("v2\n")
            git(core, "add", "mixed.py")
            git(core, *maint, "commit", "-q", "-m", "chore: maintainer follow-up on mixed.py")

            public = repo(pathlib.Path(tmp) / "public", {"alice.py": "v0\n", "mixed.py": "v0\n", "old.md": "clean\n"})
            git(public, *maint, "commit", "-q", "-m", "public base")

            # Without --since, sync ignores the old forbidden-author commit in history and succeeds cleanly!
            old_root = public_tree.ROOT
            public_tree.ROOT = core
            try:
                self.assertEqual(public_tree.main(["sync", "--dest", str(public)]), 0)
            finally:
                public_tree.ROOT = old_root

            attrs = public_tree.harvest_attributions(core, dest=public, source="HEAD", since=base_sha, include_ledger=False)
            self.assertIn(public_tree.INTERNAL_OWNER_SENTINEL, attrs["file_owners"]["mixed.py"])
            shas = public_tree.commit_sync(core, public, "sync: unbrowse-core", attributions=attrs, per_contributor=True)
            self.assertEqual(len(shas), 2)
            alice_files = subprocess.run(
                ["git", "diff-tree", "--no-commit-id", "--name-only", "-r", shas[0]],
                cwd=public, capture_output=True, text=True, check=True,
            ).stdout.splitlines()
            final_files = subprocess.run(
                ["git", "diff-tree", "--no-commit-id", "--name-only", "-r", shas[1]],
                cwd=public, capture_output=True, text=True, check=True,
            ).stdout.splitlines()
            self.assertEqual(alice_files, ["alice.py"])
            self.assertIn("mixed.py", final_files)

    def test_harvest_and_sync_fail_closed_when_trailer_matches_forbidden(self):
        with tempfile.TemporaryDirectory() as tmp:
            maint = ["-c", "user.name=lekt9", "-c", "user.email=maintainer@example.test"]
            core = repo(pathlib.Path(tmp) / "core", {
                ".github/public-tree-forbidden": "acmecorp\ta client's name\n",
                ".github/public-tree-exclude": ".github/public-tree-forbidden\n",
                "base.md": "base\n",
            })
            git(core, *maint, "commit", "-q", "-m", "base")
            base_sha = subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=core, capture_output=True, text=True, check=True
            ).stdout.strip()
            (core / "ok.md").write_text("clean file\n")
            git(core, "add", "ok.md")
            git(core, "-c", "user.name=acmecorp-dev", "-c", "user.email=9999+acmecorp-dev@users.noreply.github.com",
                "commit", "-q", "-m", "feat: harmless content with forbidden author")
            with self.assertRaises(ValueError) as ctx:
                public_tree.harvest_attributions(core, source="HEAD", since=base_sha)
            self.assertIn("acmecorp", str(ctx.exception))

            public = repo(pathlib.Path(tmp) / "public", {"keep.md": "untouched"})
            old = public_tree.ROOT
            public_tree.ROOT = core
            try:
                self.assertEqual(public_tree.main(["trailers", "--since", base_sha]), 1)
                self.assertEqual(public_tree.main(["sync", "--dest", str(public), "--since", base_sha]), 1)
            finally:
                public_tree.ROOT = old
            self.assertEqual((public / "keep.md").read_text(), "untouched")
            self.assertFalse((public / "ok.md").exists())


if __name__ == "__main__":
    unittest.main()
