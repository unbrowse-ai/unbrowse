#!/bin/sh
# The node's jev/Clef typed loop is gone (Lewis, 10 Dec 2026: "remove the old jev/clef if it doesn't work"; it reached
# 3 of 6 fixed goals on a member node, below the 4 set beforehand). A goal-directed open is the open alone: the node
# has no jev module, starts no jev program, signs no Clef pass for one, and its reply carries no `clef` block.
set -u
cd "$(dirname "$0")/../.."
src=unbrowse-node/app/src
found=$(git grep -n -E 'mod jev;|crate::jev::|UNBROWSE_JEV|jev-agent-browser isn|clef_systemone|reply\["clef"\]' -- "$src")
if [ -n "$found" ]; then
  echo "the node still runs the jev typed loop on a goal-directed open:"; echo "$found"; exit 1
fi
[ -e "$src/jev.rs" ] && { echo "the node still holds jev.rs"; exit 1; }
echo "NO_JEV_LOOP_OK"
cargo test --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node api::browse
