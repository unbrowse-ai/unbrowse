#!/bin/sh
# The promotion gate on the tree about to ship (UNB-208): fetches what CI measured on that tree and asks
# promotion_gate.py whether it may go to public.
#
#   promotion-gate.sh <tree> <folder> [--pre-tag]
#
# Reads three artifacts by name: `coverage-summary-<tree>` (coverage.yml, on the push of the release branch) and
# `gate-bank-full-<tree>` (gate-bank.yml, the whole bank on that push), both of this repository, and the bench on the
# top 1,000 sites (gate-1k.yml, UNB-307: its results, the runner it ran on, and the regressions to re-read). The bench
# runs in core only, and public's tree never equals core's, so it is read from unbrowse-core by the source digest of
# what it measures (source_digest.py: the node, the browser and the SDKs, copied to public byte for byte):
# `gate-1k-src-<digest>`: in core with GH_TOKEN; in public from CORE_BENCH_DIR, where release.yml's core-bench job
# left it (read with CORE_ARTIFACTS_READ_TOKEN, a fine-grained token with Actions: read on unbrowse-ai/unbrowse-core
# alone, held by that job only). Then the cleaning phase's record, `<folder>/clean.txt`
# (public_clean.py, run by release.yml just before this): in public it must be PUBLIC_CLEAN_OK for exactly <tree>.
#
# A missing artifact, token or record is UNMEASURED, which the gate refuses. Needs GH_TOKEN with actions: read, and gh,
# unzip and python3; installs nothing and runs nothing it downloads: the artifacts are JSON and text, read by
# promotion_gate.py from the checkout. Exits 1 when the gate refuses, printing each rule unmet.
set -eu

tree=$1
dir=$2
stage=${3:-}
case "$stage:$GITHUB_REPOSITORY" in
  :* | --pre-tag:unbrowse-ai/unbrowse) ;;
  *) echo "unknown promotion stage" >&2; exit 2 ;;
esac
mkdir -p "$dir"
core=${CORE_REPOSITORY:-unbrowse-ai/unbrowse-core}

fetch() { # fetch <repo> <artifact name> <token> [jq selector]
  if [ -z "$3" ]; then
    echo "no token to read $1's artifacts: $2 is UNMEASURED"
    return 0
  fi
  id=$(GH_TOKEN=$3 gh api "repos/$1/actions/artifacts?name=$2&per_page=100" \
    --jq "${4:-[.artifacts[] | select(.expired | not)][0].id // empty}" || true)
  if [ -z "$id" ]; then
    echo "no artifact $2 in $1: its part is UNMEASURED"
    return 0
  fi
  GH_TOKEN=$3 gh api "repos/$1/actions/artifacts/$id/zip" > "$dir/$2.zip"
  unzip -o -q "$dir/$2.zip" -d "$dir/$2"
  echo "read artifact $2 ($1, $id)"
}

for name in "coverage-summary-$tree" "gate-bank-full-$tree"; do
  fetch "$GITHUB_REPOSITORY" "$name" "${GH_TOKEN:-}"
done
set -- \
  --coverage "$dir/coverage-summary-$tree/coverage-summary.json" \
  --bank-results "$dir/gate-bank-full-$tree/results.jsonl" \
  --clean-record "$dir/clean.txt" \
  --md "$dir/verdict.md"
[ "$GITHUB_REPOSITORY" = "$core" ] || set -- "$@" --clean-tree "$tree"
if [ "$stage" = --pre-tag ]; then
  echo "public's tag checks core's benchmark at publication"
else
  # The checkout may not hold the tree (promotion-gate.yml).
  src=$(gh api "repos/$GITHUB_REPOSITORY/git/trees/$tree" --jq '.tree[] | select(.type == "tree") | "\(.path)\t\(.sha)"' |
    python3 -I .github/scripts/source_digest.py --listing -)
  echo "source digest of $tree: $src"
  if [ "$GITHUB_REPOSITORY" = "$core" ]; then
    fetch "$core" "gate-1k-src-$src" "${GH_TOKEN:-}" \
      '[.artifacts[] | select((.expired | not) and .workflow_run.head_repository_id == .workflow_run.repository_id and ((.workflow_run.head_branch // "") | startswith("release/")))][0].id // empty'
  elif [ -n "${CORE_BENCH_DIR:-}" ] && [ -f "$CORE_BENCH_DIR/promotion-results.jsonl" ] &&
    [ -s "$CORE_BENCH_DIR/promotion-meta.json" ] && [ "$(cat "$CORE_BENCH_DIR/digest")" = "$src" ]; then
    # release.yml's core-bench job read it from core with the read-only token and handed it on as data.
    mkdir -p "$dir/gate-1k-src-$src"
    cp "$CORE_BENCH_DIR/promotion-results.jsonl" "$CORE_BENCH_DIR/promotion-meta.json" "$dir/gate-1k-src-$src/"
    echo "read artifact gate-1k-src-$src ($core, by the core-bench job)"
  else
    echo "no gate-1k-src-$src from $core (the core-bench job read none, or for another source): the bench is UNMEASURED"
  fi
  set -- "$@" --top1k-results "$dir/gate-1k-src-$src/promotion-results.jsonl" \
    --top1k-meta "$dir/gate-1k-src-$src/promotion-meta.json" --top1k-source "$src" --top1k-rereads "$dir/rereads.json"
fi
python3 -I .github/scripts/promotion_gate.py check "$@"
