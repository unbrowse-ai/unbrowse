"""Revert pull requests and branches (`revert/*`) run no CI, coverage, QA, review, steward, approval or report jobs.

`open-revert.sh` opens the revert pull request without dispatching CI, and every pull-request or PR-following workflow
(other than `main-source-guard.yml`, which still blocks merges into `main` or `release/**`) skips every job — including
verdict jobs — on `revert/*`.
"""
from __future__ import annotations

import pathlib
import re
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
WORKFLOWS = ROOT / ".github/workflows"
OPEN_REVERT = ROOT / ".github/scripts/open-revert.sh"

# main-source-guard.yml must stay active so a `revert/*` PR targeting `main` or `release/**` is still rejected.
KEEP_ON_REVERT_PR = {"main-source-guard.yml"}

# workflow_run workflows that follow PR runs and must skip when workflow_run.head_branch is `revert/*`.
PR_FOLLOWERS = (
    "opencode-approvals.yml",
    "opencode-review.yml",
    "opencode-steward.yml",
    "pr-report.yml",
)

# Workflows triggered by pull_request that also support workflow_dispatch and must skip on refs/heads/revert/*.
DISPATCHABLE_PR_WORKFLOWS = (
    "ci.yml",
    "coverage.yml",
    "npm-install-gate.yml",
    "promotion-gate.yml",
)


def _load(path: pathlib.Path) -> dict:
    doc = yaml.safe_load(path.read_text()) or {}
    if True in doc and "on" not in doc:
        doc["on"] = doc.pop(True)
    return doc


def _triggers(doc: dict) -> set[str]:
    on = doc.get("on") or {}
    if isinstance(on, str):
        return {on}
    if isinstance(on, list):
        return set(on)
    return set(on.keys())


def _tokenize(expr: str) -> list[tuple[str, object]]:
    tokens: list[tuple[str, object]] = []
    i = 0
    n = len(expr)
    while i < n:
        ch = expr[i]
        if ch.isspace():
            i += 1
        elif expr.startswith("&&", i):
            tokens.append(("AND", "&&"))
            i += 2
        elif expr.startswith("||", i):
            tokens.append(("OR", "||"))
            i += 2
        elif expr.startswith("==", i):
            tokens.append(("EQ", "=="))
            i += 2
        elif expr.startswith("!=", i):
            tokens.append(("NE", "!="))
            i += 2
        elif ch == "!":
            tokens.append(("NOT", "!"))
            i += 1
        elif ch == "(":
            tokens.append(("LP", "("))
            i += 1
        elif ch == ")":
            tokens.append(("RP", ")"))
            i += 1
        elif ch == "'":
            end = expr.find("'", i + 1)
            if end < 0:
                raise AssertionError(f"unterminated string in `if`: {expr!r}")
            tokens.append(("VAL", expr[i + 1 : end]))
            i = end + 1
        elif expr[i : i + 4] == "true" and (i + 4 == n or not (expr[i + 4].isalnum() or expr[i + 4] == "_")):
            tokens.append(("VAL", True))
            i += 4
        elif expr[i : i + 5] == "false" and (i + 5 == n or not (expr[i + 5].isalnum() or expr[i + 5] == "_")):
            tokens.append(("VAL", False))
            i += 5
        else:
            raise AssertionError(f"unhandled token at {i} in `if`: {expr[i:]!r} (expr={expr!r})")
    return tokens


def _parse_expr(tokens: list[tuple[str, object]]) -> object:
    pos = 0

    def peek() -> tuple[str, object] | None:
        return tokens[pos] if pos < len(tokens) else None

    def take(kind: str) -> tuple[str, object]:
        nonlocal pos
        tok = peek()
        if tok is None or tok[0] != kind:
            raise AssertionError(f"expected {kind}, got {tok!r} in {tokens!r}")
        pos += 1
        return tok

    def parse_or() -> object:
        val = parse_and()
        while (tok := peek()) is not None and tok[0] == "OR":
            pos_prev = take("OR")
            _ = pos_prev
            rhs = parse_and()
            val = bool(val) or bool(rhs)
        return val

    def parse_and() -> object:
        val = parse_cmp()
        while (tok := peek()) is not None and tok[0] == "AND":
            take("AND")
            rhs = parse_cmp()
            val = bool(val) and bool(rhs)
        return val

    def parse_cmp() -> object:
        val = parse_unary()
        while (tok := peek()) is not None and tok[0] in ("EQ", "NE"):
            op = take(tok[0])[0]
            rhs = parse_unary()
            val = (val == rhs) if op == "EQ" else (val != rhs)
        return val

    def parse_unary() -> object:
        if (tok := peek()) is not None and tok[0] == "NOT":
            take("NOT")
            return not bool(parse_unary())
        if (tok := peek()) is not None and tok[0] == "LP":
            take("LP")
            val = parse_or()
            take("RP")
            return val
        return take("VAL")[1]

    result = parse_or()
    if pos != len(tokens):
        raise AssertionError(f"trailing tokens at {pos}: {tokens[pos:]!r}")
    return result


def _gh_literal(val: object) -> str:
    if isinstance(val, bool):
        return "true" if val else "false"
    return "'" + str(val).replace("'", "") + "'"


def eval_if(expr: object, ctx: dict[str, object]) -> bool:
    """Evaluate a GitHub Actions job `if:` expression under `ctx`, with `needs.*` at its most permissive (true)."""
    if expr is None:
        return True
    s = " ".join(str(expr).split())
    if s.startswith("${{") and s.endswith("}}"):
        s = s[3:-2].strip()

    s = re.sub(r"\b(?:always|success|failure)\(\)", "true", s)
    s = re.sub(r"\bcancelled\(\)", "false", s)

    def _starts_with(match: re.Match[str]) -> str:
        key, prefix = match.group(1), match.group(2)
        if key not in ctx:
            raise AssertionError(f"unknown context key in startsWith: {key!r} (expr={expr!r})")
        return "true" if str(ctx[key]).startswith(prefix) else "false"

    s = re.sub(r"\bstartsWith\(\s*([A-Za-z0-9_.]+)\s*,\s*'([^']*)'\s*\)", _starts_with, s)

    for key in sorted(ctx, key=len, reverse=True):
        s = re.sub(rf"(?<![A-Za-z0-9_.]){re.escape(key)}(?![A-Za-z0-9_.])", _gh_literal(ctx[key]), s)

    # Any remaining needs.* checks default to true (most permissive), so only a real guard can return False.
    s = re.sub(r"\bneeds\.[\w.-]+\s*(?:==|!=)\s*'[^']*'", "true", s)
    s = re.sub(r"\bneeds\.[\w.-]+", "true", s)

    return bool(_parse_expr(_tokenize(s)))


def _pr_ctx(head_ref: str, *, same_repo: bool = True, draft: bool = False, base_ref: str = "staging",
            event_name: str = "pull_request", ref: str | None = None, merged: bool = True) -> dict[str, object]:
    repo = "unbrowse-ai/unbrowse-core"
    return {
        "github.event_name": event_name,
        "github.repository": repo,
        "github.head_ref": head_ref if event_name == "pull_request" else "",
        "github.base_ref": base_ref if event_name == "pull_request" else "",
        "github.ref": ref if ref is not None else "refs/pull/999/merge",
        "github.event.pull_request.draft": draft,
        "github.event.pull_request.merged": merged,
        "github.event.pull_request.base.ref": base_ref,
        "github.event.pull_request.head.ref": head_ref,
        "github.event.pull_request.head.repo.full_name": repo if same_repo else "fork/unbrowse-core",
        "github.event.workflow_run.event": "",
        "github.event.workflow_run.head_branch": "",
        "github.event.workflow_run.head_repository.full_name": "",
        "github.event.workflow_run.conclusion": "",
        "github.event.workflow_run.name": "",
        "vars.OPENCODE_STEWARD": "on",
        "vars.GH_HOSTED_OS_ENABLED": "false",
    }


def _workflow_run_ctx(head_branch: str, *, conclusion: str = "success", name: str = "CI",
                      same_repo: bool = True) -> dict[str, object]:
    repo = "unbrowse-ai/unbrowse-core"
    return {
        "github.event_name": "workflow_run",
        "github.repository": repo,
        "github.head_ref": "",
        "github.base_ref": "",
        "github.ref": "refs/heads/staging",
        "github.event.pull_request.draft": False,
        "github.event.pull_request.merged": False,
        "github.event.pull_request.base.ref": "",
        "github.event.pull_request.head.ref": "",
        "github.event.pull_request.head.repo.full_name": "",
        "github.event.workflow_run.event": "pull_request",
        "github.event.workflow_run.head_branch": head_branch,
        "github.event.workflow_run.head_repository.full_name": repo if same_repo else "fork/unbrowse-core",
        "github.event.workflow_run.conclusion": conclusion,
        "github.event.workflow_run.name": name,
        "vars.OPENCODE_STEWARD": "on",
        "vars.GH_HOSTED_OS_ENABLED": "false",
    }


class RevertCiSkipsAllTest(unittest.TestCase):
    def test_open_revert_does_not_dispatch_any_workflow(self):
        code_lines = [
            line for line in OPEN_REVERT.read_text().splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        code = "\n".join(code_lines)
        self.assertNotIn("workflow run", code, "open-revert.sh must not start CI on the revert branch")

    def test_every_pull_request_workflow_skips_every_job_on_revert_branch(self):
        checked = []
        revert_ctx = _pr_ctx("revert/0123456789ab")
        for path in sorted(WORKFLOWS.glob("*.y*ml")):
            doc = _load(path)
            if "pull_request" not in _triggers(doc):
                continue
            if path.name in KEEP_ON_REVERT_PR:
                continue
            pr_trigger = (doc.get("on") or {}).get("pull_request")
            pr_branches = (pr_trigger.get("branches") or []) if isinstance(pr_trigger, dict) else []
            target_branch = "staging" if (not pr_branches or "staging" in pr_branches) else pr_branches[0]
            normal_ctx = _pr_ctx("fix/normal-change", base_ref=target_branch)
            checked.append(path.name)
            jobs = doc.get("jobs") or {}
            self.assertTrue(jobs, path.name)
            any_runs_normally = False
            for jname, job in jobs.items():
                cond = job.get("if")
                self.assertFalse(
                    eval_if(cond, revert_ctx),
                    f"{path.name}:{jname} runs on a revert/* PR (if={cond!r})",
                )
                if eval_if(cond, normal_ctx):
                    any_runs_normally = True
            self.assertTrue(any_runs_normally, f"{path.name}: no job runs on a normal PR")
        self.assertGreaterEqual(len(checked), 9, f"expected all PR workflows to be checked, got {checked}")

    def test_main_source_guard_still_blocks_revert_prs_to_main_and_release(self):
        doc = _load(WORKFLOWS / "main-source-guard.yml")
        jobs = doc["jobs"]
        self.assertTrue(eval_if(jobs["guard"].get("if"), _pr_ctx("revert/0123456789ab", base_ref="main")))
        self.assertTrue(eval_if(jobs["fixes-only"].get("if"), _pr_ctx("revert/0123456789ab", base_ref="release/13.21")))

    def test_pr_agent_checks_verdict_still_runs_and_fails_for_a_fork_named_revert(self):
        doc = _load(WORKFLOWS / "pr-agent-checks.yml")
        verdict_if = doc["jobs"]["verdict"].get("if")
        self.assertFalse(eval_if(verdict_if, _pr_ctx("revert/0123456789ab", same_repo=True)))
        self.assertTrue(
            eval_if(verdict_if, _pr_ctx("revert/evil", same_repo=False)),
            "a fork PR named revert/* must still run verdict so it fails red",
        )

    def test_dispatchable_pr_workflows_skip_when_dispatched_on_revert_branch(self):
        revert_dispatch = _pr_ctx("", event_name="workflow_dispatch", ref="refs/heads/revert/0123456789ab")
        staging_dispatch = _pr_ctx("", event_name="workflow_dispatch", ref="refs/heads/staging")
        for wf in DISPATCHABLE_PR_WORKFLOWS:
            doc = _load(WORKFLOWS / wf)
            any_runs_on_staging = False
            for jname, job in (doc.get("jobs") or {}).items():
                cond = job.get("if")
                self.assertFalse(
                    eval_if(cond, revert_dispatch),
                    f"{wf}:{jname} runs on workflow_dispatch for refs/heads/revert/* (if={cond!r})",
                )
                if eval_if(cond, staging_dispatch):
                    any_runs_on_staging = True
            self.assertTrue(any_runs_on_staging, f"{wf}: no job runs on staging workflow_dispatch")

    def test_workflow_run_followers_skip_revert_branches(self):
        for wf in PR_FOLLOWERS:
            doc = _load(WORKFLOWS / wf)
            for jname, job in (doc.get("jobs") or {}).items():
                cond = job.get("if")
                for conclusion, name in (("success", "PR signal (no credential)"), ("success", "Code review"), ("failure", "CI")):
                    self.assertFalse(
                        eval_if(cond, _workflow_run_ctx("revert/0123456789ab", conclusion=conclusion, name=name)),
                        f"{wf}:{jname} runs on workflow_run for revert/* ({name}/{conclusion})",
                    )
            # Normal branch still runs under an appropriate triggering run.
            sample = (
                ("success", "PR signal (no credential)") if wf == "opencode-review.yml"
                else ("failure", "CI")
            )
            self.assertTrue(
                any(eval_if(j.get("if"), _workflow_run_ctx("fix/normal", conclusion=sample[0], name=sample[1]))
                    for j in (doc.get("jobs") or {}).values()),
                f"{wf}: no job runs on normal workflow_run",
            )

    def test_pull_request_review_skips_revert_even_when_github_head_ref_is_empty(self):
        doc = _load(WORKFLOWS / "opencode-approvals.yml")
        cond = doc["jobs"]["approvals"].get("if")
        # On pull_request_review, GitHub leaves github.head_ref empty and populates github.event.pull_request.head.ref.
        self.assertFalse(eval_if(cond, _pr_ctx("revert/0123456789ab", event_name="pull_request_review")))
        self.assertTrue(eval_if(cond, _pr_ctx("fix/normal", event_name="pull_request_review")))

    def test_evaluator_positive_controls(self):
        revert_ctx = _pr_ctx("revert/0123456789ab")
        self.assertTrue(eval_if(None, revert_ctx))
        self.assertTrue(eval_if("always()", revert_ctx))
        self.assertTrue(
            eval_if("(github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)", revert_ctx)
        )


if __name__ == "__main__":
    unittest.main()
