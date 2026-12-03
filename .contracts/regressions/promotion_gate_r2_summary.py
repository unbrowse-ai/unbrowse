#!/usr/bin/env python3
"""Standing regression for R2 summary/ persistence and promotion-gate.sh / coverage-base.sh lookup.

Guards that:
1. ci_artifact.py supports --scope summary for put (OIDC-authenticated) and get (works without OIDC token).
2. unbrowse-ci-artifacts/src/worker.js serves public GET /v1/objects/summary/<key> while keeping PUT and
   all runs/ paths behind verifyOidc.
3. coverage.yml, gate-bank.yml, gate-1k.yml persist summary/ artifacts on staging and release/* pushes,
   and release.yml / promotion-gate.yml / coverage.yml pass CI_ARTIFACTS_URL into promotion-gate.sh
   and coverage-base.sh.
4. promotion-gate.sh fetches coverage-summary-<tree>, gate-bank-full-<tree>, and gate-1k-<tree> from
   CI_ARTIFACTS_URL (--scope summary) without needing GitHub Artifacts when R2 has them.
"""
from __future__ import annotations

import http.server
import io
import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CI_ARTIFACT = ROOT / ".github" / "scripts" / "ci_artifact.py"
PROMOTION_GATE_SH = ROOT / ".github" / "scripts" / "promotion-gate.sh"
COVERAGE_BASE_SH = ROOT / ".github" / "scripts" / "coverage-base.sh"
WORKER_JS = ROOT / "unbrowse-ci-artifacts" / "src" / "worker.js"
WORKFLOWS = ROOT / ".github" / "workflows"


def make_tar_gz(files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for name, data in files.items():
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            tf.addfile(info, io.BytesIO(data))
    return buf.getvalue()


class StubR2Server:
    def __init__(self) -> None:
        self.objects: dict[str, bytes] = {}
        self.requests: list[tuple[str, str, str | None]] = []
        self.fail_next_gets = 0
        server_self = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                auth = self.headers.get("Authorization")
                server_self.requests.append(("GET", self.path, auth))
                if self.path.startswith("/oidc"):
                    body = json.dumps({"value": "stub-oidc-jwt"}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if self.path.startswith("/v1/objects/"):
                    if server_self.fail_next_gets > 0:
                        server_self.fail_next_gets -= 1
                        self.send_response(500)
                        self.end_headers()
                        return
                    key = self.path[len("/v1/objects/") :]
                    if not key.startswith("summary/") and auth != "Bearer stub-oidc-jwt":
                        self.send_response(401)
                        self.end_headers()
                        return
                    data = server_self.objects.get(key)
                    if data is None:
                        self.send_response(404)
                        self.end_headers()
                        return
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                    return
                self.send_response(404)
                self.end_headers()

            def do_PUT(self) -> None:
                auth = self.headers.get("Authorization")
                server_self.requests.append(("PUT", self.path, auth))
                if auth != "Bearer stub-oidc-jwt":
                    self.send_response(401)
                    self.end_headers()
                    return
                if self.path.startswith("/v1/objects/"):
                    key = self.path[len("/v1/objects/") :]
                    n = int(self.headers.get("Content-Length", "0"))
                    server_self.objects[key] = self.rfile.read(n)
                    body = json.dumps({"ok": True, "key": key}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()


class PromotionGateR2SummaryTest(unittest.TestCase):
    def test_ci_artifact_summary_scope_put_and_unauthenticated_get(self) -> None:
        srv = StubR2Server()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                src = pathlib.Path(tmp) / "src"
                dst = pathlib.Path(tmp) / "dst"
                src.mkdir()
                (src / "coverage-summary.json").write_text('{"parts":{}}', encoding="utf-8")

                env_put = {
                    **os.environ,
                    "CI_ARTIFACTS_URL": srv.url,
                    "ACTIONS_ID_TOKEN_REQUEST_URL": f"{srv.url}/oidc",
                    "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "req-tok",
                }
                r_put = subprocess.run(
                    [
                        sys.executable,
                        "-I",
                        str(CI_ARTIFACT),
                        "put",
                        "--scope",
                        "summary",
                        "--name",
                        "coverage-summary-deadbeef",
                        "--path",
                        str(src),
                    ],
                    env=env_put,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(r_put.returncode, 0, r_put.stderr + r_put.stdout)
                self.assertIn("summary/coverage-summary-deadbeef.tar.gz", srv.objects)

                env_get = {
                    k: v
                    for k, v in os.environ.items()
                    if k not in ("ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN", "GITHUB_RUN_ID")
                }
                env_get["CI_ARTIFACTS_URL"] = srv.url
                srv.fail_next_gets = 1
                r_get = subprocess.run(
                    [
                        sys.executable,
                        "-I",
                        str(CI_ARTIFACT),
                        "get",
                        "--scope",
                        "summary",
                        "--name",
                        "coverage-summary-deadbeef",
                        "--path",
                        str(dst),
                    ],
                    env=env_get,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(r_get.returncode, 0, r_get.stderr + r_get.stdout)
                self.assertEqual((dst / "coverage-summary.json").read_text(encoding="utf-8"), '{"parts":{}}')
        finally:
            srv.close()

    def test_worker_allows_public_summary_get_only(self) -> None:
        text = WORKER_JS.read_text(encoding="utf-8")
        # Public GET on summary/ must happen before verifyOidc, while PUT remains after verifyOidc.
        idx_oidc = text.index("const claims = await verifyOidc(request, env);")
        before_oidc = text[:idx_oidc]
        after_oidc = text[idx_oidc:]
        self.assertIn('request.method === "GET"', before_oidc)
        self.assertIn('key.startsWith("summary/")', before_oidc)
        self.assertNotIn("bucket.put", before_oidc)
        self.assertIn('request.method === "PUT"', after_oidc)

    def test_workflows_persist_and_wire_summary_artifacts(self) -> None:
        cov = (WORKFLOWS / "coverage.yml").read_text(encoding="utf-8")
        self.assertIn('--scope summary --name "coverage-summary-${{ steps.tree.outputs.tree }}"', cov)
        self.assertIn("CI_ARTIFACTS_URL: ${{ vars.CI_ARTIFACTS_URL }}", cov[cov.index("coverage-base.sh") - 300 : cov.index("coverage-base.sh")])

        gb = (WORKFLOWS / "gate-bank.yml").read_text(encoding="utf-8")
        self.assertIn('--scope summary --name "gate-bank-full-', gb)
        self.assertIn('--scope summary --name "${{ env.name }}"', gb)

        g1k = (WORKFLOWS / "gate-1k.yml").read_text(encoding="utf-8")
        self.assertIn("id-token: write", g1k)

        for wf_name in ("release.yml", "promotion-gate.yml"):
            text = (WORKFLOWS / wf_name).read_text(encoding="utf-8")
            idx = text.index("promotion-gate.sh")
            self.assertIn("CI_ARTIFACTS_URL: ${{ vars.CI_ARTIFACTS_URL }}", text[idx - 350 : idx], wf_name)

        sh = PROMOTION_GATE_SH.read_text(encoding="utf-8")
        self.assertIn("ci_artifact.py get --scope summary", sh)
        cb = COVERAGE_BASE_SH.read_text(encoding="utf-8")
        self.assertIn("ci_artifact.py get --scope summary", cb)

    def test_promotion_gate_sh_reads_from_r2_without_gh(self) -> None:
        srv = StubR2Server()
        try:
            tree = "0123456789abcdef0123456789abcdef01234567"
            srv.objects[f"summary/coverage-summary-{tree}.tar.gz"] = make_tar_gz(
                {"coverage-summary.json": json.dumps({"parts": {}}).encode()}
            )
            srv.objects[f"summary/gate-bank-full-{tree}.tar.gz"] = make_tar_gz(
                {"results.jsonl": b""}
            )
            srv.objects[f"summary/gate-1k-{tree}.tar.gz"] = make_tar_gz(
                {"results.jsonl": b"", "meta.json": b"{}"}
            )
            with tempfile.TemporaryDirectory() as tmp:
                # Provide a failing stub `gh` on PATH to prove R2 was used and `gh` was never needed.
                bin_dir = pathlib.Path(tmp) / "bin"
                bin_dir.mkdir()
                fake_gh = bin_dir / "gh"
                fake_gh.write_text("#!/bin/sh\necho 'gh should not be called' >&2\nexit 99\n", encoding="utf-8")
                fake_gh.chmod(0o755)

                out_dir = pathlib.Path(tmp) / "promo"
                env = {
                    **os.environ,
                    "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
                    "CI_ARTIFACTS_URL": srv.url,
                    "GITHUB_REPOSITORY": "unbrowse-ai/unbrowse-core",
                }
                r = subprocess.run(
                    ["sh", str(PROMOTION_GATE_SH), tree, str(out_dir)],
                    cwd=str(ROOT),
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                # promotion_gate.py will refuse empty summaries (exit 1), which is expected;
                # what matters is all 3 artifacts were fetched from R2 and `gh` was never called.
                self.assertNotIn("gh should not be called", r.stderr)
                self.assertTrue((out_dir / f"coverage-summary-{tree}" / "coverage-summary.json").is_file(), r.stdout + r.stderr)
                self.assertTrue((out_dir / f"gate-bank-full-{tree}" / "results.jsonl").is_file(), r.stdout + r.stderr)
                self.assertTrue((out_dir / f"gate-1k-{tree}" / "meta.json").is_file(), r.stdout + r.stderr)
        finally:
            srv.close()


if __name__ == "__main__":
    unittest.main()
