"""Standing regression check for the 2026-12-05 overnight PR integration (#1173, #1175, #1178, #1180, #1181).

Verifies the cross-PR seams that naive merges broke:
1. CLAUDE.md and AGENTS.md stay identical.
2. Tracked fixtures (including #1180's pick fixtures) pass #1181's secret_scan.py with zero hits,
   and test_secret_scan.py passes (including tracked symlinks and >5MB files).
3. .deploy/traffic.mjs expands $CF_WORKERS_SUBDOMAIN via deploy.mjs readManifest so staging soak
   probes and scheduled traffic rounds never hit a literal placeholder hostname.
4. .github/behaviour.json covers the serving-path behaviour tests added for #1173 and #1180.
"""
import filecmp
import json
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def run(cmd, env=None):
    r = subprocess.run(cmd, cwd=ROOT, env=env, capture_output=True, text=True)
    if r.returncode != 0:
        sys.stderr.write(f"FAIL {' '.join(cmd)} (exit {r.returncode})\n{r.stdout}\n{r.stderr}\n")
        sys.exit(1)
    return r.stdout.strip()


def main():
    assert filecmp.cmp(ROOT / "CLAUDE.md", ROOT / "AGENTS.md", shallow=False), "CLAUDE.md and AGENTS.md differ"

    scan_out = run([sys.executable, "-I", ".github/scripts/secret_scan.py"])
    assert "SECRET_SCAN_OK" in scan_out, scan_out

    run([sys.executable, "-I", ".github/scripts/test/test_secret_scan.py"])

    env = {**os.environ, "CF_WORKERS_SUBDOMAIN": "example-sub"}
    probe_check = (
        'import { readManifestOr, trafficPlan } from "./.deploy/traffic.mjs";'
        'const m = readManifestOr(".deploy/manifest.json");'
        'const probe = m?.soak?.probe?.staging ?? "";'
        'const plan = trafficPlan(m, "staging");'
        'if (!probe.includes("example-sub") || probe.includes("$")) { console.error("UNEXPANDED_PROBE", probe); process.exit(2); }'
        'if (!plan.run.length || plan.run.some((r) => r.cmd.includes("$"))) { console.error("UNEXPANDED_CMD", plan.run); process.exit(3); }'
        'console.log("TRAFFIC_MANIFEST_OK");'
    )
    t_out = run(["node", "--input-type=module", "-e", probe_check], env=env)
    assert "TRAFFIC_MANIFEST_OK" in t_out, t_out

    beh = json.loads((ROOT / ".github/behaviour.json").read_text())
    tests = set(beh.get("tests", []))
    required = {
        "api::tests::a_single_item_goal_accepts_a_rendered_page_with_one_dateline",
        "api::tests::structured_non_link_replies_keep_their_fields_over_embedded_markup",
    }
    missing = sorted(required - tests)
    assert not missing, f"missing behaviour tests in .github/behaviour.json: {missing}"

    print(f"OVERNIGHT_INTEGRATION_OK {scan_out} | {t_out} | behaviour_tests={len(tests)}")


if __name__ == "__main__":
    main()
