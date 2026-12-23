"""Tests for integrations/check.py."""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class IntegrationsCheck(unittest.TestCase):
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

    def test_a_codex_plugin_missing_its_skills_directory_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            write(repo / ".claude-plugin" / "marketplace.json", json.dumps({"plugins": []}))
            write(repo / ".agents" / "plugins" / "marketplace.json",
                  json.dumps({"plugins": [{"name": "x", "source": {"path": "./integrations/codex"}}]}))
            write(repo / "integrations" / "codex" / ".codex-plugin" / "plugin.json",
                  json.dumps({"name": "x"}))
            write(repo / "integrations" / "codex" / ".mcp.json",
                  json.dumps({"mcpServers": {"unbrowse": {"command": "unbrowse", "args": ["mcp", "--agent", "codex"]}}}))
            write(repo / "unbrowse-node" / "agent-api.json", json.dumps({"primitives": [{"tool": "do"}]}))
            write(repo / "integrations" / "openclaw" / "openclaw.plugin.json", json.dumps({"skills": []}))
            write(repo / "integrations" / "openclaw" / "package.json", json.dumps({"files": []}))
            write(repo / "skills" / "unbrowse" / "SKILL.md",
                  "---\nname: unbrowse\ndescription: " + "x" * 90 + "\n---\n")
            write(repo / "unbrowse-sdk" / "codegen" / "generate.py", "import sys\nsys.exit(0)\n")
            write(repo / "README.md", "")
            shutil.copy(ROOT / "integrations" / "check.py", repo / "integrations" / "check.py")
            r = subprocess.run([sys.executable, "-I", str(repo / "integrations" / "check.py")],
                               capture_output=True, text=True)
            self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("Codex plugin skills directory", r.stderr)


if __name__ == "__main__":
    unittest.main()
