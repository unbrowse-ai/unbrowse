#!/usr/bin/env python3
"""Standing contract: Python SDK distribution is named `unbrowse-py` on PyPI while preserving
`import unbrowse`, `unbrowse`/`unb` console scripts, and `sign-artifact-manifest.mjs` wheel support."""
from __future__ import annotations

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
PYPROJECT = ROOT / "unbrowse-sdk" / "python" / "pyproject.toml"
README = ROOT / "unbrowse-sdk" / "python" / "README.md"
SIGN_MANIFEST = ROOT / ".github" / "scripts" / "sign-artifact-manifest.mjs"
PUBLISH_WF = ROOT / ".github" / "workflows" / "publish-pypi.yml"


class UnbrowsePyPackageContract(unittest.TestCase):
    def test_pyproject_declares_unbrowse_py_and_keeps_import_and_scripts(self) -> None:
        text = PYPROJECT.read_text(encoding="utf-8")
        project = text.split("[project]", 1)[1].split("\n[", 1)[0]
        self.assertRegex(project, r'(?m)^name\s*=\s*"unbrowse-py"$')
        self.assertIn("[project.urls]", text)
        urls = text.split("[project.urls]", 1)[1].split("\n[", 1)[0]
        self.assertIn("Homepage =", urls)
        self.assertIn("Repository =", urls)
        scripts = text.split("[project.scripts]", 1)[1].split("\n[", 1)[0]
        self.assertIn('unbrowse = "unbrowse.cli:main"', scripts)
        self.assertIn('unb = "unbrowse.cli:main"', scripts)
        wheel = text.split("[tool.hatch.build.targets.wheel]", 1)[1].split("\n[", 1)[0]
        self.assertIn('packages = ["src/unbrowse"]', wheel)

    def test_readme_install_uses_unbrowse_py(self) -> None:
        text = README.read_text(encoding="utf-8")
        self.assertIn("pip install unbrowse-py", text)
        self.assertNotRegex(text, r"pip install (?:unbrowse(?:\s|$)|\"unbrowse\[)")

    def test_sign_artifact_manifest_accepts_unbrowse_py_wheel(self) -> None:
        src = SIGN_MANIFEST.read_text(encoding="utf-8")
        m = re.search(r"/\^([^/]+)\$/\.test\(name\)", src)
        self.assertIsNotNone(m, "missing filename allowlist regex in sign-artifact-manifest.mjs")
        pat = re.compile(f"^{m.group(1)}$")
        for ok_name in (
            "unbrowse-13.22.0.tgz",
            "unbrowse-13.22.0-py3-none-any.whl",
            "unbrowse_py-0.1.0-py3-none-any.whl",
            "unbrowse_py-13.23.0-py3-none-macosx_11_0_arm64.whl",
        ):
            self.assertRegex(ok_name, pat)
        self.assertNotRegex("evil-1.0.0.whl", pat)

    def test_publish_pypi_workflow_exists_and_gates_public_repo(self) -> None:
        self.assertTrue(PUBLISH_WF.is_file(), f"missing {PUBLISH_WF}")
        wf = PUBLISH_WF.read_text(encoding="utf-8")
        self.assertIn("unbrowse-ai/unbrowse", wf)
        self.assertIn("workflow_dispatch", wf)


if __name__ == "__main__":
    unittest.main()
