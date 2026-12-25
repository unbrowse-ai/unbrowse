#!/bin/sh
# The 50-wall sweep: every antibot or captcha wall in wall-sites-50.json, read through one scratch node.
#
#   sh test-banks/popular-sites/run_walls.sh <shard> <of> <port> <node folder>
#
# It reads the bank in groups of five (run_bank.py takes at most five sites a batch), one group after another, and
# writes under /tmp/wallrun-<shard>/:
#
#   reads-<shard>-<group>.json   the group's record, in run_bank.py's own shape
#   times-<shard>.jsonl          the seconds each site took, for hard_sites.py report
#   group-<shard>-<group>.log    what run_bank.py said
#
# Start the node first with scratch-node.sh (ALLOW_HEADED=1: the door a headless Chrome cannot clear is opened in a
# window, and the warm call that follows is the browserless one being measured). Then:
#
#   python3 hard_sites.py report --list wall-sites-50.json --reads /tmp/wallrun-0 --md /tmp/walls.md
#
# Shards are round robin over the list's order, so no shard takes all the Cloudflare walls at once.
set -eu
shard=${1:?usage: run_walls.sh <shard> <of> <port> <node folder>}
of=${2:?}; port=${3:?}; folder=${4:?}
PATH="${HOME}/.nvm/versions/node/v26.13.1/bin:${PATH}"; export PATH
bank=$(cd "$(dirname "$0")" && pwd)
out=/tmp/wallrun-$shard
mkdir -p "$out"
python3 - "$bank/wall-sites-50.json" "$shard" "$of" > "$out/sites.txt" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
shard, of = int(sys.argv[2]), int(sys.argv[3])
for n, case in enumerate(doc["cases"]):
    if n % of == shard:
        print(case["site"])
PY
group=0
while :; do
  batch=$(sed -n "$((group * 5 + 1)),$((group * 5 + 5))p" "$out/sites.txt" | paste -sd, -)
  [ -n "$batch" ] || break
  start=$(date +%s)
  ( cd "$bank" && python3 run_bank.py run --cases wall-sites-50.json --sites "$batch" --seed 2026-12-10 \
      --out "$out/reads-$shard-$group.json" --samples "$out/samples-$shard-$group" \
      --node "http://127.0.0.1:$port" --token-file "$folder/token" --node-home "$folder/home/node" \
      --node-log "$folder/node.log" --guard-log "$folder/guard.log" --browser-program auto ) > "$out/group-$shard-$group.log" 2>&1 || true
  end=$(date +%s)
  python3 - "$out/reads-$shard-$group.json" "$out/times-$shard.jsonl" "$((end - start))" <<'PY'
import json, sys
path, times, seconds = sys.argv[1], sys.argv[2], int(sys.argv[3])
try:
    doc = json.load(open(path))
    names = [s["site"] for s in doc.get("sites", [])] + [s["site"] for s in doc.get("skipped", [])]
except Exception:
    names = []
each = seconds // max(1, len(names))
with open(times, "a") as fh:
    for name in names:
        fh.write(json.dumps({"site": name, "seconds": each}) + "\n")
PY
  # Chrome's own downloaded models are about 5 MB a profile and the walk keeps a profile per host: not the node's state.
  find "$folder/home/node/profiles" -name optimization_guide_model_store -prune -exec rm -rf {} + 2>/dev/null || true
  group=$((group + 1))
done
echo "shard $shard of $of done: $(wc -l < "$out/sites.txt") site(s) asked"
