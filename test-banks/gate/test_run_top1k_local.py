"""Tests for test-banks/gate/run_top1k_local.py using stand-in scratch nodes and stand-in Claude.

Run: python3 -m unittest test-banks/gate/test_run_top1k_local.py -v
"""
import json
import os
import pathlib
import socket
import stat
import sys
import tempfile
import textwrap
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import run_gate  # noqa: E402
import run_top1k_local as local_bench  # noqa: E402


FAKE_SCRATCH = textwrap.dedent(r'''
    #!/bin/sh
    set -eu
    dir=$1
    mkdir -p "$dir/home"
    echo "$PORT" >> "$FAKE_PORTS"
    echo "$dir" >> "$FAKE_DIRS"
    echo "unb_testtoken" > "$dir/token"
    sleep 30 >/dev/null 2>&1 < /dev/null &
    echo $! > "$dir/node.pid"
''').lstrip()

FAKE_CLAUDE = textwrap.dedent(r'''
    #!/usr/bin/env python3
    import json, os, sys
    args = sys.argv[1:]
    prompt = args[args.index("-p") + 1]
    is_client = "--mcp-config" in args
    count_file = os.environ["FAKE_COUNT"]
    if is_client:
        mcp = json.load(open(args[args.index("--mcp-config") + 1]))
        node_url = mcp["mcpServers"]["unbrowse"]["env"]["UNBROWSE_NODE"]
        with open(os.environ["FAKE_LOG"], "a") as f:
            f.write(json.dumps({"node": node_url, "warm": "This warm task" in prompt, "prompt": prompt[:120]}) + "\n")
        mode = os.environ.get("FAKE_MODE", "ok")
        if mode == "cred":
            print(json.dumps({"type": "result", "result": "Credit balance is too low", "total_cost_usd": 0.0, "num_turns": 1}))
            sys.exit(0)
        if mode == "all_infra":
            print(json.dumps({"type": "result", "result": "The unbrowse tools are not available (failed to connect).", "total_cost_usd": 0.0, "num_turns": 1}))
            sys.exit(0)
        if mode == "one_error_rest_infra":
            n = int(open(count_file).read()) if os.path.exists(count_file) else 0
            open(count_file, "w").write(str(n + 1))
            if n == 0:
                print(json.dumps({"type": "result", "result": "Connection closed", "total_cost_usd": 0.0, "num_turns": 1}))
            else:
                print(json.dumps({"type": "result", "result": "The unbrowse tools are not available (failed to connect).", "total_cost_usd": 0.0, "num_turns": 1}))
            sys.exit(0)
        if mode == "error_first":
            n = int(open(count_file).read()) if os.path.exists(count_file) else 0
            open(count_file, "w").write(str(n + 1))
            if n == 0 and "This warm task" not in prompt:
                print(json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "mcp__unbrowse__unbrowse_do", "input": {"url": "https://a.test/"}}]}}))
                print(json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "{\"how\":\"learned\",\"ok\":true,\"route_id\":\"r1\"}"}]}]}}))
                print(json.dumps({"type": "result", "result": "ran out of turns", "total_cost_usd": 0.01, "num_turns": 2}))
                sys.exit(0)
        how = "called" if "This warm task" in prompt else "learned"
        print(json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "mcp__unbrowse__unbrowse_do", "input": {"url": "https://a.test/"}}]}}))
        print(json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": json.dumps({"how": how, "ok": True, "route_id": "r1"})}]}]}}))
        ans = {"status": "answered", "answer": "three items", "items": ["a", "b", "c"], "source_url": "https://a.test/"}
        print(json.dumps({"type": "result", "result": "```json\n" + json.dumps(ans) + "\n```", "total_cost_usd": 0.02, "num_turns": 2}))
    else:
        verdict = {"meets_check": True, "finished": True, "why": "ok"}
        print(json.dumps({"type": "result", "result": "```json\n" + json.dumps(verdict) + "\n```", "total_cost_usd": 0.002}))
''').lstrip()


def _make_exec(path: pathlib.Path, content: str) -> pathlib.Path:
    path.write_text(content)
    path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return path


class PortPoolTests(unittest.TestCase):
    def test_never_hands_out_owner_port_and_isolates_devnet_pairs(self):
        pool = local_bench.PortPool(base=7786, span=200)
        p1 = pool.acquire()
        p2 = pool.acquire()
        try:
            self.assertNotIn(7787, (p1, p1 + 1, p2, p2 + 1))
            self.assertNotIn(7788, (p1, p1 + 1, p2, p2 + 1))
            self.assertGreaterEqual(abs(p1 - p2), 2)
        finally:
            pool.release(p1)
            pool.release(p2)

    def test_skips_port_already_bound(self):
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.bind(("127.0.0.1", 0))
        sock.listen(1)
        taken = sock.getsockname()[1]
        self.addCleanup(sock.close)
        pool = local_bench.PortPool(base=taken, span=200)
        got = pool.acquire()
        self.addCleanup(lambda: pool.release(got))
        self.assertNotIn(taken, (got, got + 1))


class LocalRunnerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.out_dir = self.root / "out"
        self.scratch_root = self.root / "s"
        self.scratch_root.mkdir()
        self.bank = self.root / "top.json"
        self.bank.write_text(json.dumps({
            "cases": [
                {"site": f"site{i}.test", "tranco_rank": i, "url": f"https://site{i}.test/", "goal": "read front page"}
                for i in range(1, 5)
            ]
        }))
        self.scratch = _make_exec(self.root / "scratch.sh", FAKE_SCRATCH)
        self.claude = _make_exec(self.root / "claude", FAKE_CLAUDE)
        self.fake_node = _make_exec(self.root / "unbrowse-node", "#!/bin/sh\n")
        self.fake_unb = _make_exec(self.root / "unb", "#!/bin/sh\n")
        self.fake_browser = _make_exec(self.root / "agent-browser", "#!/bin/sh\n")
        # Stand-in Node 25+ probe script so tests run even without Node 25 installed.
        self.fake_signing = _make_exec(self.root / "node25", "#!/bin/sh\nexit 0\n")
        self.ports_log = self.root / "ports.txt"
        self.dirs_log = self.root / "dirs.txt"
        self.calls_log = self.root / "calls.jsonl"
        self.count_file = self.root / "count.txt"
        self._old_env = {k: os.environ.get(k) for k in ("FAKE_PORTS", "FAKE_DIRS", "FAKE_LOG", "FAKE_MODE", "FAKE_COUNT")}
        os.environ.update(
            FAKE_PORTS=str(self.ports_log),
            FAKE_DIRS=str(self.dirs_log),
            FAKE_LOG=str(self.calls_log),
            FAKE_COUNT=str(self.count_file),
            FAKE_MODE="ok",
        )

    def tearDown(self):
        for k, v in self._old_env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        self.tmp.cleanup()

    def _base_argv(self, *extra: str) -> list[str]:
        return [
            "--out-dir", str(self.out_dir),
            "--bank", str(self.bank),
            "--workers", "2",
            "--per", "2",
            "--claude", str(self.claude),
            "--node", str(self.fake_node),
            "--unb", str(self.fake_unb),
            "--browser", str(self.fake_browser),
            "--signing-program", str(self.fake_signing),
            "--scratch-script", str(self.scratch),
            "--scratch-root", str(self.scratch_root),
            "--runner", "local-test",
            "--no-build",
            *extra,
        ]

    def test_runs_batches_in_parallel_cleans_scratch_and_writes_meta_and_score(self):
        rc = local_bench.main(self._base_argv())
        self.assertEqual(rc, 0)
        res = run_gate.load_results(str(self.out_dir / "results.jsonl"))
        self.assertEqual(len(res), 8)
        self.assertTrue(all(r["outcome"] == "right" for r in res.values()))
        # Two batches of 2 sites each used two distinct scratch dirs and cleaned both up.
        dirs = [pathlib.Path(d) for d in self.dirs_log.read_text().splitlines() if d.strip()]
        self.assertEqual(len(dirs), 2)
        for d in dirs:
            self.assertFalse(d.exists(), f"scratch dir {d} was not cleaned up")
        meta = json.loads((self.out_dir / "meta.json").read_text())
        self.assertEqual(meta["runner"], "local-test")
        self.assertTrue((self.out_dir / "score.md").exists())
        # Resuming does no extra work once all sites have measured verdicts.
        before_calls = len(self.calls_log.read_text().splitlines())
        rc2 = local_bench.main(self._base_argv())
        self.assertEqual(rc2, 0)
        self.assertEqual(len(self.calls_log.read_text().splitlines()), before_calls)

    def test_reruns_error_task_once_on_fresh_node(self):
        os.environ["FAKE_MODE"] = "error_first"
        rc = local_bench.main(self._base_argv("--first", "1", "--workers", "1", "--per", "1"))
        self.assertEqual(rc, 0)
        attempts = run_gate.load_attempts(str(self.out_dir / "results.jsonl"))
        self.assertEqual([r["outcome"] for r in attempts["top1k:site1.test"]], ["error", "right"])
        self.assertEqual([r["outcome"] for r in attempts["top1k:site1.test#warm"]], ["honest_fail", "right"])
        dirs = [d for d in self.dirs_log.read_text().splitlines() if d.strip()]
        self.assertEqual(len(dirs), 2, "rerun must use a fresh scratch node")

    def test_credential_refusal_stops_remaining_batches(self):
        os.environ["FAKE_MODE"] = "cred"
        rc = local_bench.main(self._base_argv("--workers", "1", "--per", "1"))
        self.assertEqual(rc, 2)
        dirs = [d for d in self.dirs_log.read_text().splitlines() if d.strip()]
        self.assertEqual(len(dirs), 1, "credential refusal must stop scheduling further batches")

    def test_all_infra_batch_stops_remaining_batches(self):
        os.environ["FAKE_MODE"] = "all_infra"
        rc = local_bench.main(self._base_argv("--workers", "1", "--per", "1"))
        self.assertEqual(rc, 2)
        dirs = [d for d in self.dirs_log.read_text().splitlines() if d.strip()]
        self.assertEqual(len(dirs), 1, "all-infra batch must stop scheduling further batches")

    def test_dead_node_batch_with_error_and_infra_stops_remaining_batches(self):
        os.environ["FAKE_MODE"] = "one_error_rest_infra"
        rc = local_bench.main(self._base_argv("--workers", "1", "--per", "2"))
        self.assertEqual(rc, 2)
        dirs = [d for d in self.dirs_log.read_text().splitlines() if d.strip()]
        self.assertEqual(len(dirs), 1, "batch with 0 measured outcomes and mostly infra must stop further batches")

    def test_stop_file_prevents_starting_batches(self):
        self.out_dir.mkdir(parents=True, exist_ok=True)
        (self.out_dir / "STOP").write_text("stop\n")
        rc = local_bench.main(self._base_argv())
        self.assertEqual(rc, 0)
        self.assertFalse(self.dirs_log.exists())


if __name__ == "__main__":
    unittest.main()
