#!/bin/sh
# The promotion gate on the tree about to ship (UNB-208): fetches what CI measured on that tree and asks
# promotion_gate.py whether it may go to public.
#
#   promotion-gate.sh <tree> <folder>
#
# Reads three artifacts of this repository by name: `coverage-summary-<tree>` (coverage.yml, on the push of the release
# branch), `gate-bank-full-<tree>` (gate-bank.yml, the whole bank on that push) and `gate-1k-<tree>` (gate-1k.yml, the
# top 1,000 sites on that push, UNB-307: its results, the runner it ran on, and the regressions to re-read). A missing
# one is UNMEASURED, which the gate refuses. Needs GH_TOKEN with actions: read, and gh, unzip and python3; installs
# nothing and runs nothing it downloads: the artifacts are JSON and text, read by promotion_gate.py from the checkout.
# Exits 1 when the gate refuses, printing each rule unmet.
set -eu

tree=$1
dir=$2
mkdir -p "$dir"

# A waiver names one version, one rule and why, in .github/promotion-waivers (`<version> coverage|bank|top1k <reason>`):
# only that exact release version skips the waived rules; every other release stays fully gated.
if [ -n "${VERSION:-}" ] && [ -f .github/promotion-waivers ]; then
  waived() { awk -v v="$VERSION" -v k="$1" '$1 == v && $2 == k { $1 = ""; $2 = ""; sub(/^ +/, ""); print; exit }' .github/promotion-waivers; }
  cov=$(waived coverage)
  bank=$(waived bank)
  top1k=$(waived top1k)
  [ -z "$cov" ] || echo "::warning::code coverage waived for $VERSION: $cov"
  [ -z "$bank" ] || echo "::warning::the task bank waived for $VERSION: $bank"
  [ -z "$top1k" ] || echo "::warning::the 1k-site bench waived for $VERSION: $top1k"
  if [ -n "$cov" ] && [ -n "$bank" ] && [ -n "$top1k" ]; then
    printf 'PROMOTION_WAIVED: coverage, the task bank, and the 1k-site bench are waived for %s (.github/promotion-waivers)\n' "$VERSION" | tee "$dir/verdict.md"
    exit 0
  fi
fi

for name in "coverage-summary-$tree" "gate-bank-full-$tree" "gate-1k-$tree"; do
  if [ -n "${CI_ARTIFACTS_URL:-}" ] && \
     python3 -I .github/scripts/ci_artifact.py get --scope summary --name "$name" --path "$dir/$name" >/dev/null 2>&1; then
    echo "read artifact $name (r2 summary)"
    continue
  fi
  id=$(gh api "repos/$GITHUB_REPOSITORY/actions/artifacts?name=$name&per_page=20" \
    --jq '[.artifacts[] | select(.expired | not)][0].id // empty')
  if [ -z "$id" ]; then
    echo "no artifact $name: its part is UNMEASURED"
    continue
  fi
  gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$id/zip" > "$dir/$name.zip"
  unzip -o -q "$dir/$name.zip" -d "$dir/$name"
  echo "read artifact $name ($id)"
done

python3 -I .github/scripts/promotion_gate.py check \
  --coverage "$dir/coverage-summary-$tree/coverage-summary.json" \
  --bank-results "$dir/gate-bank-full-$tree/results.jsonl" \
  --top1k-results "$dir/gate-1k-$tree/results.jsonl" \
  --top1k-meta "$dir/gate-1k-$tree/meta.json" \
  --top1k-rereads "$dir/rereads.json" \
  --md "$dir/verdict.md"
