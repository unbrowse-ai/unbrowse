#!/usr/bin/env python3
"""Regression guard: node raises RLIMIT_NOFILE, releases site proxy listeners + active/half-closed/idle tunnels,
bounds unb idle client pool, and accepts amazon.com.sg <-> amazon.sg vault logins."""
from __future__ import annotations

import pathlib
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class NodeFdExhaustionAndVaultTwin(unittest.TestCase):
    def test_proxy_runtime_release_and_tunnel_reaping_tests_pass(self) -> None:
        for filt in [
            "releasing_a_site_proxy_closes_its_listener_and_cancels_active_tunnels",
            "half_closed_or_errored_proxy_tunnel_closes_promptly_without_leaking",
            "idle_proxy_tunnel_reaps_after_idle_limit",
        ]:
            proc = subprocess.run(
                [
                    "cargo",
                    "test",
                    "--manifest-path",
                    str(ROOT / "unbrowse-node/Cargo.toml"),
                    "-p",
                    "unbrowse-learn",
                    "--lib",
                    "--locked",
                    filt,
                    "--",
                    "--nocapture",
                ],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"{filt} failed:\n{proc.stdout}\n{proc.stderr}")
            self.assertIn(f"{filt} ... ok", proc.stdout, f"{filt} did not run:\n{proc.stdout}")

    def test_node_nofile_limit_browse_release_and_vault_twins_pass(self) -> None:
        browse_src = (ROOT / "unbrowse-node/app/src/browse.rs").read_text()
        self.assertIn("unbrowse_learn::proxy::release", browse_src)

        for filt in [
            "raise_nofile_limit_raises_low_soft_limit_without_exceeding_hard_limit",
            "a_login_saved_for_one_official_domain_fills_on_the_sites_other_official_domains",
        ]:
            proc = subprocess.run(
                [
                    "cargo",
                    "test",
                    "--manifest-path",
                    str(ROOT / "unbrowse-node/Cargo.toml"),
                    "-p",
                    "unbrowse-node-app",
                    "--bin",
                    "unbrowse-node",
                    "--locked",
                    filt,
                    "--",
                    "--nocapture",
                ],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"{filt} failed:\n{proc.stdout}\n{proc.stderr}")
            self.assertIn(f"{filt} ... ok", proc.stdout, f"{filt} did not run:\n{proc.stdout}")

        vault_src = (ROOT / "unbrowse-node/app/src/vault.rs").read_text()
        self.assertIn('"amazon.com.sg"', vault_src)

    def test_unb_bounds_idle_client_socket_pool(self) -> None:
        for rel in ("unbrowse-node/app/src/bin/unb.rs", "unbrowse-node/app/src/signed_client.rs"):
            src = (ROOT / rel).read_text()
            self.assertIn("pool_max_idle_per_host", src, rel)
            self.assertIn("pool_idle_timeout", src, rel)


if __name__ == "__main__":
    unittest.main()
