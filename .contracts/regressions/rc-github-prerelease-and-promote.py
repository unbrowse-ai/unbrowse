#!/usr/bin/env python3
import pathlib
import subprocess
import sys
import yaml

ROOT = pathlib.Path(__file__).resolve().parents[2]
RELEASE_YML = ROOT / ".github/workflows/release.yml"
PROMOTE_YML = ROOT / ".github/workflows/promote-rc.yml"

errors = []

rel_text = RELEASE_YML.read_text(encoding="utf-8")
try:
    rel_data = yaml.safe_load(rel_text)
except Exception as e:
    errors.append(f"release.yml invalid YAML: {e}")
    rel_data = {}

rel_job = (rel_data or {}).get("jobs", {}).get("release", {})
rel_if = str(rel_job.get("if", ""))
rel_needs = rel_job.get("needs", [])

if "pre-production" not in rel_if:
    errors.append("release.yml jobs.release.if must allow channel == 'pre-production' for release candidates")
if "verify-packages" not in rel_needs:
    errors.append("release.yml jobs.release.needs must include verify-packages so private core RCs can publish prereleases")
if "--prerelease" not in rel_text:
    errors.append("release.yml must publish pre-production RCs with --prerelease (not --latest)")

if not PROMOTE_YML.exists():
    errors.append(".github/workflows/promote-rc.yml must exist to promote an RC branch to main as a release")
else:
    prom_text = PROMOTE_YML.read_text(encoding="utf-8")
    try:
        prom_data = yaml.safe_load(prom_text)
    except Exception as e:
        errors.append(f"promote-rc.yml invalid YAML: {e}")
        prom_data = {}
    on_block = (prom_data or {}).get(True) or (prom_data or {}).get("on") or {}
    if "workflow_dispatch" not in on_block:
        errors.append("promote-rc.yml must support workflow_dispatch")
    if "release_branch" not in prom_text or "merge_and_tag" not in prom_text:
        errors.append("promote-rc.yml must accept release_branch and merge_and_tag inputs")
    if "gh pr create" not in prom_text or "git tag" not in prom_text:
        errors.append("promote-rc.yml must open a release/* -> main PR and tag vX.Y.Z on main to trigger release.yml")
    if "git commit-tree" not in prom_text or "-promote" not in prom_text:
        errors.append("promote-rc.yml must build a conflict-free 1-commit release/*-promote branch on top of origin/main via git commit-tree")

for test_file in [
    "test_pinned_actions.py",
    "test_place_jobs.py",
    "test_check_signing_jobs.py",
]:
    res = subprocess.run(
        [sys.executable, "-m", "unittest", "discover", "-s", ".github/scripts/test", "-p", test_file],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        errors.append(f"{test_file} failed:\n{res.stderr}\n{res.stdout}")

if errors:
    print("RC_RELEASE_FAIL:")
    for e in errors:
        print(f"  - {e}")
    sys.exit(1)

print("RC_RELEASE_OK release.yml publishes RC GitHub prereleases and promote-rc.yml promotes RC -> main release")
