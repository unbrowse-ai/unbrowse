#!/usr/bin/env python3
"""Standing regression check for Windows user PATH installation and uninstall."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def run(cmd: list[str], cwd: Path = ROOT, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, env=env, text=True, capture_output=True)


class WindowsInstallerUserPathTests(unittest.TestCase):
    def test_cargo_windows_path_and_alias_unit_tests_run_and_pass(self) -> None:
        env = os.environ.copy()
        manifest = ROOT / "unbrowse-node" / "Cargo.toml"
        lib_res = run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(manifest),
                "-p",
                "unbrowse-node-app",
                "--bin",
                "unbrowse-node",
                "install::install_cov_tests::windows_",
            ],
            env=env,
        )
        self.assertEqual(
            lib_res.returncode,
            0,
            f"install.rs windows_* unit tests failed:\n{lib_res.stdout}\n{lib_res.stderr}",
        )
        m = re.search(r"test result: ok\. (\d+) passed; 0 failed;", lib_res.stdout)
        self.assertIsNotNone(m, f"missing cargo test summary:\n{lib_res.stdout}")
        assert m is not None
        self.assertGreaterEqual(
            int(m.group(1)),
            5,
            f"expected >=5 install.rs windows_* tests to run, got {m.group(1)}:\n{lib_res.stdout}",
        )

        bin_res = run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(manifest),
                "-p",
                "unbrowse-node-app",
                "--bin",
                "unb",
                "windows_",
            ],
            env=env,
        )
        self.assertEqual(
            bin_res.returncode,
            0,
            f"unb windows_* unit tests failed:\n{bin_res.stdout}\n{bin_res.stderr}",
        )
        m2 = re.search(r"test result: ok\. (\d+) passed; 0 failed;", bin_res.stdout)
        self.assertIsNotNone(m2, f"missing unb cargo test summary:\n{bin_res.stdout}")
        assert m2 is not None
        self.assertGreaterEqual(
            int(m2.group(1)),
            1,
            f"expected >=1 unb windows_* test to run, got {m2.group(1)}:\n{bin_res.stdout}",
        )

    def test_cargo_toml_enables_windows_registry_and_broadcast_features(self) -> None:
        cargo_toml = (ROOT / "unbrowse-node" / "app" / "Cargo.toml").read_text(encoding="utf-8")
        for feat in ("Win32_System_Registry", "Win32_System_Threading", "Win32_UI_WindowsAndMessaging", "Win32_Security"):
            self.assertIn(feat, cargo_toml, f"unbrowse-node/app/Cargo.toml must enable {feat}")

    def test_nsis_installer_wires_user_path_safely_without_1024_char_truncation(self) -> None:
        nsi = (ROOT / ".github" / "installers" / "windows" / "unbrowse.nsi").read_text(encoding="utf-8")
        self.assertNotRegex(
            nsi,
            r'(?i)(ReadRegStr|WriteRegStr|WriteRegExpandStr).*"Environment"',
            "unbrowse.nsi must not use NSIS 1024-char string ops on HKCU\\Environment\\Path",
        )
        self.assertNotIn("taskkill", nsi.lower())
        stop_match = re.search(r"!macro CheckPrograms(.*?)!macroend", nsi, re.S)
        self.assertIsNotNone(stop_match, "CheckPrograms macro missing")
        assert stop_match is not None
        stop_body = stop_match.group(1)
        self.assertIn("unb.exe", stop_body, "CheckPrograms must check unb.exe")
        self.assertIn("unbrowse.exe", stop_body, "CheckPrograms must check unbrowse.exe")

        install_match = re.search(r'Section "Unbrowse" SecMain(.*?)SectionEnd', nsi, re.S)
        self.assertIsNotNone(install_match, "Install section missing")
        assert install_match is not None
        install_body = install_match.group(1)
        self.assertIn('"$INSTDIR\\unb.exe" install --commands', install_body)
        self.assertGreater(
            install_body.index('"$INSTDIR\\unb.exe" install --commands'),
            install_body.index('File "${PROGRAMS}\\unb.exe"'),
            "install --commands must run after unb.exe is extracted",
        )

        uninstall_match = re.search(r'Section "Uninstall"(.*?)SectionEnd', nsi, re.S)
        self.assertIsNotNone(uninstall_match, "Uninstall section missing")
        assert uninstall_match is not None
        uninstall_body = uninstall_match.group(1)
        self.assertIn('"$INSTDIR\\unb.exe" install --remove-commands', uninstall_body)
        self.assertLess(
            uninstall_body.index('"$INSTDIR\\unb.exe" install --remove-commands'),
            uninstall_body.index('Delete "$INSTDIR\\unb.exe"'),
            "install --remove-commands must run before deleting unb.exe",
        )
        self.assertIn('Delete "$INSTDIR\\unbrowse.exe"', uninstall_body)
        self.assertIn('DeleteRegValue HKCU "Software\\Unbrowse" "InstallDir"', uninstall_body)
        self.assertIn('DeleteRegKey /ifempty HKCU "Software\\Unbrowse"', uninstall_body)

    def test_nsis_compiles_with_makensis_when_available(self) -> None:
        if not (shutil.which("makensis") and shutil.which("7z")):
            return
        with tempfile.TemporaryDirectory(prefix="unbrowse-nsis-test-") as tmp:
            tmp_path = Path(tmp)
            prog_dir = tmp_path / "unbrowse-13.99.0-windows-x64"
            prog_dir.mkdir()
            for name in ("unbrowse-node.exe", "unb.exe", "agent-browser.exe", "unbrowse-window.exe", "README.md"):
                (prog_dir / name).write_bytes(b"stub")
            zip_path = tmp_path / "unbrowse-13.99.0-windows-x64.zip"
            zres = run(["7z", "a", "-tzip", "-bso0", str(zip_path), prog_dir.name], cwd=tmp_path)
            self.assertEqual(zres.returncode, 0, zres.stderr)
            out_dir = tmp_path / "out"
            pres = run(
                ["sh", ".github/scripts/package-windows-installer.sh", "13.99.0", str(zip_path), str(out_dir)],
                cwd=ROOT,
            )
            self.assertEqual(
                pres.returncode,
                0,
                f"package-windows-installer.sh failed:\n{pres.stdout}\n{pres.stderr}",
            )
            setup = out_dir / "Unbrowse-13.99.0-windows-x64-setup.exe"
            self.assertTrue(setup.is_file() and setup.stat().st_size > 0, "setup.exe not created")

    def test_device_test_and_docs_cover_windows_user_path(self) -> None:
        device_sh = (ROOT / ".github" / "scripts" / "installer-device-test.sh").read_text(encoding="utf-8")
        self.assertIn("unbrowse.exe", device_sh, "installer-device-test.sh must verify unbrowse.exe")
        self.assertIn("DoNotExpandEnvironmentNames", device_sh, "installer-device-test.sh must check HKCU\\Environment\\Path")

        install_md = (ROOT / "docs" / "start" / "install.md").read_text(encoding="utf-8")
        self.assertNotIn("nothing adds it to the user PATH yet", install_md)
        self.assertIn("HKCU\\Environment\\Path", install_md)


if __name__ == "__main__":
    unittest.main(verbosity=2)
