#!/usr/bin/env python3
"""Standing regression for the 3 CI blockers preventing a green release candidate:
1. Window QA check uses the actual sidebar label `Logins & Cards` (from app.zig `screen_labels`),
   not the pre-#1058 `Vault` label.
2. install-e2e.sh checks folder-only client non-detection for clients without a system-installed binary
   (so a CI runner with /usr/local/bin/hermes doesn't false-fail the folder-only check).
3. coverage.yml's rust-browser job provides Xvfb DISPLAY on headless Linux for headed browser walk tests.
"""
from __future__ import annotations

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class CiReleaseGreenFixesTest(unittest.TestCase):
    def test_window_qa_matches_app_screen_labels(self) -> None:
        app_zig = (ROOT / "unbrowse-node/window/src/app.zig").read_text(encoding="utf-8")
        m = re.search(r"pub const screen_labels = \[_\]\[\]const u8\{([^}]+)\};", app_zig)
        self.assertIsNotNone(m, "screen_labels missing in app.zig")
        labels = set(re.findall(r'"([^"]+)"', m.group(1)))
        self.assertIn("Logins & Cards", labels)

        for wf in ("pr-check.yml", "qa.yml"):
            text = (ROOT / ".github/workflows" / wf).read_text(encoding="utf-8")
            self.assertIn("click:Logins & Cards;live:2", text, wf)
            self.assertNotIn("click:Vault;live:2", text, wf)

        qa_tools = (ROOT / ".github/qa/qa_tools.py").read_text(encoding="utf-8")
        self.assertIn('"Logins & Cards"', qa_tools)

        checklist = (ROOT / ".github/qa/checklist.md").read_text(encoding="utf-8")
        self.assertIn("Logins & Cards", checklist)

    def test_install_e2e_handles_preinstalled_system_hermes(self) -> None:
        sh = (ROOT / "unbrowse-node/scripts/install-e2e.sh").read_text(encoding="utf-8")
        self.assertIn(".kiro/skills", sh)
        self.assertIn("/usr/local/bin", sh)
        self.assertNotIn('assert not every["hermes"]["found"]', sh)

    def test_coverage_rust_browser_starts_xvfb_on_linux(self) -> None:
        cov = (ROOT / ".github/workflows/coverage.yml").read_text(encoding="utf-8")
        rb = cov[cov.index("\n  rust-browser:") : cov.index("\n  sdk-typescript:")]
        self.assertIn("Xvfb", rb)
        self.assertIn("DISPLAY", rb)


if __name__ == "__main__":
    unittest.main()
