"""Tests for the Windows NSIS installer script and packaging pipeline."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


class WindowsInstallerTests(unittest.TestCase):
    def test_unbrowse_nsi_wires_user_path_safely(self) -> None:
        nsi = (ROOT / ".github" / "installers" / "windows" / "unbrowse.nsi").read_text(encoding="utf-8")
        # Standard Debian/Ubuntu NSIS uses NSIS_MAX_STRLEN=1024; reading/writing Environment\Path via
        # ReadRegStr/WriteRegExpandStr silently truncates long user PATHs.
        self.assertNotRegex(nsi, r'(?i)(ReadRegStr|WriteRegStr|WriteRegExpandStr).*"Environment"')

        self.assertNotIn("taskkill", nsi.lower())
        self.assertEqual(nsi.count("!insertmacro CheckPrograms"), 2)
        self.assertIn("CreateFileW", nsi)
        self.assertIn("SetErrorLevel 32", nsi)
        stop_body = re.search(r"!macro CheckPrograms(.*?)!macroend", nsi, re.S)
        self.assertIsNotNone(stop_body)
        assert stop_body is not None
        for exe in ("unbrowse-window.exe", "unbrowse-node.exe", "agent-browser.exe", "unb.exe", "unbrowse.exe"):
            self.assertIn(exe, stop_body.group(1))

        install_body = re.search(r'Section "Unbrowse" SecMain(.*?)SectionEnd', nsi, re.S)
        self.assertIsNotNone(install_body)
        assert install_body is not None
        self.assertIn('"$INSTDIR\\unb.exe" install --commands', install_body.group(1))
        self.assertGreater(
            install_body.group(1).index('"$INSTDIR\\unb.exe" install --commands'),
            install_body.group(1).index('File "${PROGRAMS}\\unb.exe"'),
        )

        uninstall_body = re.search(r'Section "Uninstall"(.*?)SectionEnd', nsi, re.S)
        self.assertIsNotNone(uninstall_body)
        assert uninstall_body is not None
        self.assertIn('"$INSTDIR\\unb.exe" install --remove-commands', uninstall_body.group(1))
        self.assertLess(
            uninstall_body.group(1).index('"$INSTDIR\\unb.exe" install --remove-commands'),
            uninstall_body.group(1).index('Delete "$INSTDIR\\unb.exe"'),
        )
        self.assertIn('Delete "$INSTDIR\\unbrowse.exe"', uninstall_body.group(1))

    def test_package_windows_installer_compiles_with_makensis(self) -> None:
        require = os.environ.get("UNBROWSE_REQUIRE_MAKENSIS") == "1"
        makensis = shutil.which("makensis")
        seven_z = shutil.which("7z")
        if not (makensis and seven_z):
            if require:
                self.fail(f"UNBROWSE_REQUIRE_MAKENSIS=1 but missing tools: makensis={makensis} 7z={seven_z}")
            self.skipTest("makensis or 7z not installed on this host")

        with tempfile.TemporaryDirectory(prefix="unbrowse-nsis-test-") as tmp:
            tmp_path = Path(tmp)
            prog_dir = tmp_path / "unbrowse-13.99.0-windows-x64"
            prog_dir.mkdir()
            for name in ("unbrowse-node.exe", "unb.exe", "agent-browser.exe", "unbrowse-window.exe", "README.md"):
                (prog_dir / name).write_bytes(b"stub")
            zip_path = tmp_path / "unbrowse-13.99.0-windows-x64.zip"
            zres = subprocess.run(
                [seven_z, "a", "-tzip", "-bso0", str(zip_path), prog_dir.name],
                cwd=tmp_path,
                text=True,
                capture_output=True,
            )
            self.assertEqual(zres.returncode, 0, zres.stderr)
            out_dir = tmp_path / "out"
            pres = subprocess.run(
                ["sh", ".github/scripts/package-windows-installer.sh", "13.99.0", str(zip_path), str(out_dir)],
                cwd=ROOT,
                text=True,
                capture_output=True,
            )
            self.assertEqual(pres.returncode, 0, f"makensis failed:\n{pres.stdout}\n{pres.stderr}")
            setup = out_dir / "Unbrowse-13.99.0-windows-x64-setup.exe"
            self.assertTrue(setup.is_file() and setup.stat().st_size > 0)

    def test_installer_device_test_checks_windows_user_path(self) -> None:
        device_sh = (ROOT / ".github" / "scripts" / "installer-device-test.sh").read_text(encoding="utf-8")
        self.assertIn("unbrowse.exe", device_sh)
        self.assertIn("DoNotExpandEnvironmentNames", device_sh)


if __name__ == "__main__":
    unittest.main()
