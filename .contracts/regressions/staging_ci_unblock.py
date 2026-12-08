#!/usr/bin/env python3
"""Standing regression check for staging CI unblock fixes."""
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def run(cmd):
    p = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True)
    if p.returncode != 0:
        print(p.stdout)
        print(p.stderr, file=sys.stderr)
        raise SystemExit(p.returncode)


def main():
    run([sys.executable, ".github/qa/test_passed_on_pr.py"])
    run([sys.executable, ".github/qa/test_qa_workflow.py"])
    run([sys.executable, ".github/qa/test_skill_passed.py"])
    run([sys.executable, ".github/scripts/test/test_workflow_security.py"])
    run([sys.executable, ".github/scripts/test/test_ci_fast_reliable.py"])

    e2e = (ROOT / "unbrowse-browser/cli/src/native/e2e_tests.rs").read_text()
    assert "initial page frame should reach the recorder" in e2e, "missing X5 OOPIF frame wait"
    assert "post-hover screencast frame with OOPIF cursor should reach the recorder" in e2e, "missing post-hover screencast frame wait"
    assert "send_command_no_wait" in e2e and "after_settle" in e2e and "from_millis(200)" in e2e, "missing post-hover settle + non-blocking repaint wait for ffmpeg -sseof -0.1"

    link = (ROOT / "unbrowse-node/app/src/link.rs").read_text()
    assert "let me = crate::identity(&node).unwrap().address;\n        note_joined(&me);" in link, "missing note_joined in own-wallet test"

    rpc = (ROOT / "unbrowse-node/app/src/rpc.rs").read_text()
    assert "route_coins: alloy::primitives::Address::repeat_byte(0x51)" in rpc, "missing named coins in boot_failures_heal_without_restart"

    connect = (ROOT / "unbrowse-node/app/src/connect.rs").read_text()
    assert "ErrorKind::BrokenPipe" in connect, "missing BrokenPipe guard in connect::verify"

    goal = (ROOT / "unbrowse-node/crates/learn/src/goal.rs").read_text()
    assert 'matches!(rest[2].as_str(), "this" | "that")' in goal, "missing trailing demonstrative time-adjunct trim in goal::wants_one"
    assert 'has_article' in goal and 'all_plural' in goal and 'non_plural_s' in goal, "missing narrow bare-ranking plural-tail guard in goal::wants_one"
    assert 'wants_one("Get best odds this week for my bet; return the single highest price")' in goal, "missing single-price trailing-clause regression test in goal.rs"
    assert 'wants_one("Get the top 10 hotels this week in Paris; return the winner\'s price and amenities")' in goal, "missing single-winner plural-attributes regression test in goal.rs"
    assert 'wants_one("get top 1 series this year")' in goal, "missing top-1 singular regression test in goal.rs"
    assert 'wants_one("get the top #2 series this year with title and link")' in goal, "missing rank-shorthand regression test in goal.rs"
    assert '!wants_one("get lens reviews")' in goal, "missing plural-head lens-modifier regression test in goal.rs"
    assert 'wants_one("get best price before taxes this week")' in goal, "missing prepositional-qualifier regression test in goal.rs"
    assert 'wants_one("get the latest graphics driver version")' in goal, "missing plural-modifier singular-target test in goal.rs"
    assert 'wants_one("get the current benefits year with its start date")' in goal, "missing singular time-unit head noun test in goal.rs"
    assert 'wants_one("get the best lens today with its price")' in goal, "missing singular lens/today test in goal.rs"
    assert 'wants_one("get a popular series this year with a link")' in goal, "missing singular indefinite-article series test in goal.rs"
    assert 'wants_one("get 5 now-playing movies")' in goal, "missing pre-noun adjunct list test in goal.rs"

    agent_cli = (ROOT / ".github/scripts/agent_cli.py").read_text()
    assert 'discovery_env.pop("OPENAI_API_KEY", None)' in agent_cli, "missing OPENAI_API_KEY strip in MCP discovery"
    assert 'if servers and (args["stream"] or needs_prefix_expansion):' in agent_cli, "missing lazy MCP discovery guard"
    assert 'isinstance(last_err, subprocess.TimeoutExpired)' in agent_cli, "missing sanitized MCP discovery error formatting"

    app_zig = (ROOT / "unbrowse-node/window/src/app.zig").read_text()
    assert ".width = 460" in app_zig, "missing wide toaster for long ask hostnames"

    for wf in (".github/workflows/pr-agent-checks.yml", ".github/workflows/qa.yml"):
        txt = (ROOT / wf).read_text()
        verdict_blocks = [b.split('\n      - name: ', 1)[0] for b in txt.split('- name: Verdict\n')[1:]]
        qa_verdict_blocks = [b for b in verdict_blocks if 'qa-verdict.json' in b]
        assert len(qa_verdict_blocks) == 1, f"expected 1 QA Verdict step in {wf}, got {len(qa_verdict_blocks)}"
        verdict_block = qa_verdict_blocks[0]
        assert 'select(type == "object" and .result == "fail")' in verdict_block, f"missing object-guarded failing QA check filter in {wf}"
        assert 'Failing QA checks:' in verdict_block and '.note' not in verdict_block, f"Verdict step must log only check numbers, never raw unredacted notes in {wf}"
        assert '"::error::Check' not in verdict_block, f"untrusted verdict note must not emit workflow command in {wf}"

    cov = (ROOT / ".github/workflows/coverage.yml").read_text()
    assert "^test result: FAILED|" in cov, "missing FAILED-only filter in coverage.yml"

    print("STAGING_CI_UNBLOCK_OK")


if __name__ == "__main__":
    main()
