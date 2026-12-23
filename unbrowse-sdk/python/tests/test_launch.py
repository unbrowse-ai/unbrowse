"""The Python launcher pays for SDK types only on SDK access."""
import os
from pathlib import Path
import subprocess
import sys
import unittest

SRC = Path(__file__).resolve().parents[1] / "src"
sys.path.insert(0, str(SRC))


class LaunchTests(unittest.TestCase):
    def test_light_launcher(self):
        script = """
import sys
from unbrowse.cli import main
assert main(['--version']) == 0
assert 'unbrowse.client' not in sys.modules, 'launcher imported SDK client'
assert 'unbrowse._generated' not in sys.modules, 'launcher imported wire types'
"""
        output = subprocess.check_output([sys.executable, "-c", script], env={**os.environ, "PYTHONPATH": str(SRC)})
        import unbrowse
        self.assertEqual(output.decode().strip(), f"unbrowse {unbrowse.__version__}")

    def test_exports(self):
        import unbrowse
        from unbrowse import Unbrowse, UnbrowseNode, wire, OwnerCommands
        self.assertIs(Unbrowse, UnbrowseNode)
        self.assertIs(wire.OwnerCommands, OwnerCommands)
        for name in unbrowse.__all__:
            self.assertIn(name, dir(unbrowse))
            self.assertIs(getattr(unbrowse, name), getattr(unbrowse, name))
        with self.assertRaises(AttributeError):
            getattr(unbrowse, "unknown_export")
