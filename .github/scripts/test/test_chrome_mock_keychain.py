"""Every direct headless Chrome launch must disable OS keychain access.

When tests or harnesses run with an isolated HOME (no ~/Library/Keychains/login.keychain-db),
launching Google Chrome without both `--use-mock-keychain` and `--password-store=basic` causes
macOS SecurityAgent to block on a modal "A keychain cannot be found to store 'Chrome.'" dialog.
"""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[3]
SCAN_ROOTS = ("unbrowse-node", "unbrowse-browser", "scripts", "test-banks", "skills")
SUFFIXES = {".rs", ".py", ".sh", ".ts", ".js", ".mjs"}
SKIP_DIRS = {"target", "node_modules", ".git", "fixtures", "__pycache__"}
# Canonical CDP launchers manage keychain flags via explicit LaunchOptions + dedicated unit tests.
CANONICAL_LAUNCHERS = {
    "unbrowse-node/crates/browser/src/cdp/chrome.rs",
    "unbrowse-browser/cli/src/native/cdp/chrome.rs",
    "unbrowse-browser/cli/src/native/cdp/electron.rs",
}
LAUNCH_MARKERS = ("--user-data-dir", "--remote-debugging-port", "--dump-dom")
REQUIRED_FLAGS = ("--use-mock-keychain", "--password-store=basic")
WINDOW = 10


def find_offending_launches(text: str, relpath: str) -> list[str]:
    """Return descriptions of direct `--headless=new` launches missing keychain-mock flags."""
    if relpath in CANONICAL_LAUNCHERS:
        return []
    lines = text.splitlines()
    offenders: list[str] = []
    for idx, line in enumerate(lines):
        if "--headless=new" not in line:
            continue
        start = max(0, idx - WINDOW)
        end = min(len(lines), idx + WINDOW + 1)
        snippet = "\n".join(lines[start:end])
        if not any(marker in snippet for marker in LAUNCH_MARKERS):
            continue
        missing = [flag for flag in REQUIRED_FLAGS if flag not in snippet]
        if missing:
            offenders.append(f"{relpath}:{idx + 1} missing {', '.join(missing)}")
    return offenders


def scan_repo(root: Path = ROOT) -> list[str]:
    offenders: list[str] = []
    for top in SCAN_ROOTS:
        base = root / top
        if not base.exists():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file() or path.suffix not in SUFFIXES:
                continue
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            relpath = path.relative_to(root).as_posix()
            text = path.read_text(encoding="utf-8", errors="replace")
            offenders.extend(find_offending_launches(text, relpath))
    return offenders


class ChromeMockKeychainTests(unittest.TestCase):
    def test_every_direct_headless_chrome_launch_mocks_keychain(self):
        offenders = scan_repo(ROOT)
        self.assertEqual(
            offenders,
            [],
            "Direct headless Chrome launches must pass both --use-mock-keychain and "
            "--password-store=basic so isolated-HOME runs never trigger OS keychain popups:\n  "
            + "\n  ".join(offenders),
        )

    def test_checker_rejects_missing_keychain_flags(self):
        rust_bad = '''
        let child = Command::new(path)
            .args(["--headless=new", "--remote-debugging-port=0", "--disable-gpu"])
            .arg(format!("--user-data-dir={}", profile.display()))
            .spawn();
        '''
        self.assertEqual(
            find_offending_launches(rust_bad, "unbrowse-node/app/src/example.rs"),
            ["unbrowse-node/app/src/example.rs:3 missing --use-mock-keychain, --password-store=basic"],
        )

        py_partial = '''
        subprocess.run([CHROME, '--headless=new', '--use-mock-keychain', '--user-data-dir=' + prof])
        '''
        self.assertEqual(
            find_offending_launches(py_partial, "scripts/example.py"),
            ["scripts/example.py:2 missing --password-store=basic"],
        )

        rust_ok = '''
        let child = Command::new(path)
            .args(["--headless=new", "--remote-debugging-port=0", "--use-mock-keychain", "--password-store=basic"])
            .arg(format!("--user-data-dir={}", profile.display()))
            .spawn();
        '''
        self.assertEqual(find_offending_launches(rust_ok, "unbrowse-node/app/src/example.rs"), [])


if __name__ == "__main__":
    unittest.main()
