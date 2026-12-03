import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def test_binary():
    binary = os.environ.get("ROUTE_PROBE_TEST_BINARY")
    if binary:
        return Path(binary)
    build = subprocess.run(
        ["cargo", "test", "--locked", "-p", "unbrowse-learn", "--bin", "route_probe",
         "--no-run", "--message-format=json"],
        cwd="unbrowse-node",
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    for line in build.stdout.splitlines():
        artifact = json.loads(line)
        if (artifact.get("executable") and artifact.get("profile", {}).get("test")
                and artifact.get("target", {}).get("name") == "route_probe"):
            return Path(artifact["executable"])
    raise SystemExit("Cargo did not report the route_probe test executable.")


def check(binary, scratch):
    def start(test):
        return subprocess.Popen(
            [binary, "--exact", "tests::" + test, "--nocapture"],
            env={**os.environ, "TMPDIR": scratch, "TEMP": scratch, "TMP": scratch},
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )

    with start("a_step_the_browser_opened_is_answered_from_its_own_capture_or_fails_saying_why") as first:
        deadline = time.monotonic() + 10
        while not list(Path(scratch).rglob("*.jsonl")):
            if first.poll() is not None or time.monotonic() >= deadline:
                first.kill()
                output, _ = first.communicate()
                raise SystemExit(f"The first probe did not write a browser capture.\n{output}")
            time.sleep(0.02)

        with start("a_browser_that_keeps_landing_on_a_challenge_is_a_failure_that_says_so") as second:
            for probe in (first, second):
                output, _ = probe.communicate(timeout=65)
                print(output, end="")
                if probe.returncode != 0 or "1 passed" not in output:
                    raise SystemExit("A concurrent route_probe test failed.")
    print("Both route_probe tests passed with a shared system temporary directory.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="gitea-route-probe-") as directory:
        check(test_binary(), directory)
