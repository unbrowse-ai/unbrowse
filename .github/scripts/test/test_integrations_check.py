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


    def test_a_manifest_of_the_wrong_shape_is_reported_not_a_crash(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            # Every file parses as JSON; none is the shape the checker reads.
            write(repo / ".claude-plugin" / "marketplace.json",
                  json.dumps({"plugins": ["oops", {"name": "c", "source": "./integrations/claude"}]}))
            write(repo / "integrations" / "claude" / ".claude-plugin" / "plugin.json",
                  json.dumps({"name": "c", "userConfig": ["not-a-dict"]}))
            write(repo / "integrations" / "claude" / ".mcp.json",
                  json.dumps({"mcpServers": ["not-a-dict"]}))
            write(repo / ".agents" / "plugins" / "marketplace.json",
                  json.dumps({"plugins": [{"name": "x", "source": "./integrations"}]}))
            write(repo / "integrations" / ".codex-plugin" / "plugin.json",
                  json.dumps({"name": "x", "mcpServers": 7}))
            write(repo / "unbrowse-node" / "agent-api.json",
                  json.dumps({"primitives": ["oops", {"nope": 1}]}))
            write(repo / "integrations" / "openclaw" / "openclaw.plugin.json",
                  json.dumps({"skills": [7]}))
            write(repo / "integrations" / "openclaw" / "package.json",
                  json.dumps({"files": [7]}))
            write(repo / "skills" / "unbrowse" / "SKILL.md",
                  "---\nname: unbrowse\ndescription: " + "x" * 90 + "\n---\n")
            write(repo / "unbrowse-sdk" / "codegen" / "generate.py", "import sys\nsys.exit(0)\n")
            write(repo / "README.md", "")
            shutil.copy(ROOT / "integrations" / "check.py", repo / "integrations" / "check.py")
            r = subprocess.run([sys.executable, "-I", str(repo / "integrations" / "check.py")],
                               capture_output=True, text=True)
            self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertNotIn("Traceback", r.stderr)
            self.assertIn("userConfig should be a JSON object", r.stderr)
            self.assertIn("problem(s)", r.stderr)


if __name__ == "__main__":
    unittest.main()
