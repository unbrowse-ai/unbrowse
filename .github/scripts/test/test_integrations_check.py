"""integrations/check.py: a path a marketplace or manifest names stays in the repository."""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


class NamedPathTest(unittest.TestCase):
    def test_a_marketplace_source_outside_the_repository_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            repo = tmp / "repo"
            # A complete, well-formed plugin -- beside the checkout, not in it.
            write(tmp / "outside-plugin" / ".claude-plugin" / "plugin.json",
                  json.dumps({"name": "outside", "userConfig": {}}))
            write(tmp / "outside-plugin" / ".mcp.json",
                  json.dumps({"mcpServers": {"unbrowse": {"command": "unbrowse", "args": ["mcp", "--agent", "claude"]}}}))
            write(repo / ".claude-plugin" / "marketplace.json",
                  json.dumps({"plugins": [{"name": "outside", "source": "./../outside-plugin"}]}))
            write(repo / ".agents" / "plugins" / "marketplace.json", json.dumps({"plugins": []}))
            write(repo / "unbrowse-node" / "agent-api.json", json.dumps({"primitives": [{"tool": "browse"}]}))
            write(repo / "integrations" / "openclaw" / "openclaw.plugin.json", "{}")
            write(repo / "integrations" / "openclaw" / "package.json", "{}")
            write(repo / "skills" / "unbrowse" / "SKILL.md",
                  "---\nname: unbrowse\ndescription: " + "x" * 90 + "\n---\n")
            write(repo / "unbrowse-sdk" / "codegen" / "generate.py", "import sys\nsys.exit(0)\n")
            write(repo / "README.md", "")
            shutil.copy(ROOT / "integrations" / "check.py", repo / "integrations" / "check.py")
            r = subprocess.run([sys.executable, "-I", str(repo / "integrations" / "check.py")],
                               capture_output=True, text=True)
            self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("outside the repository", r.stderr)


if __name__ == "__main__":
    unittest.main()


class WrongShapeManifest(unittest.TestCase):
    """Issue #798: a manifest of the wrong shape is reported, and the check keeps going.

    CI: python3 -m unittest discover -s .github/scripts/test -p 'test_*.py' -v
    """

    def test_a_manifest_of_the_wrong_shape_is_reported_instead_of_crashing(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            write(repo / ".claude-plugin" / "marketplace.json",
                  json.dumps({"plugins": ["not-an-object"]}))
            write(repo / ".agents" / "plugins" / "marketplace.json",
                  json.dumps({"plugins": [{"name": "codexplug", "source": {"path": "./codexplug"}}]}))
            write(repo / "codexplug" / ".codex-plugin" / "plugin.json",
                  json.dumps({"name": "codexplug", "skills": "skills", "mcpServers": 12}))
            write(repo / "codexplug" / "skills" / "demo" / "SKILL.md",
                  "---\nname: unbrowse\ndescription: " + ("d" * 80) + "\n---\n")
            write(repo / "integrations" / "openclaw" / "openclaw.plugin.json",
                  json.dumps({"skills": [""]}))
            write(repo / "integrations" / "openclaw" / "package.json",
                  json.dumps({"files": [1]}))
            write(repo / "unbrowse-node" / "agent-api.json",
                  json.dumps({"primitives": [{"name": "nope"}, "not-a-primitive"]}))
            write(repo / "skills" / "unbrowse" / "SKILL.md",
                  "---\nname: unbrowse\ndescription: " + ("d" * 80) + "\n---\n**Bounties**\n\nyour owner waits on their yes\n\n")
            write(repo / "unbrowse-sdk" / "codegen" / "generate.py", "raise SystemExit(0)\n")
            write(repo / "README.md", "")
            shutil.copy(ROOT / "integrations" / "check.py", repo / "integrations" / "check.py")
            r = subprocess.run([sys.executable, "-I", str(repo / "integrations" / "check.py")],
                               capture_output=True, text=True)
            self.assertNotIn("Traceback", r.stderr)
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            for needle in (
                "a plugin entry should be an object, not 'not-an-object'",
                "a primitive needs a tool name, not {'name': 'nope'}",
                "a primitive needs a tool name, not 'not-a-primitive'",
                "plugin.json's mcpServers should be a path, not 12",
                "openclaw.plugin.json's skills entry should be a path, not ''",
                "openclaw/package.json's files entry should be a path, not 1",
            ):
                self.assertIn(needle, r.stderr, r.stderr)
