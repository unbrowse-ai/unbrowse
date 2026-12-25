#!/bin/sh
# R-owner-yes-ui-independent (Lewis, 9 December 2026): the owner's yes never waits on a dialog alone. A node question
# with a passphrase set takes `unbrowse-node confirm` from any terminal while a dialog no one is at stays up; the
# dialog's own answer still settles it; a shell command with no terminal and no screen parks its question for `confirm`
# and takes only a sealed yes for its own words. Runs the node's own unit tests and the state-machine model.
set -eu
cd "$(dirname "$0")/../.."
[ -e unbrowse-node/vendor ] || ln -s "${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/vendor" unbrowse-node/vendor
export PATH="$HOME/.cargo/bin:$PATH" CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/target}"
if command -v quint >/dev/null 2>&1; then
  quint run spec/app/owner_yes.qnt --main owner_yes --init init --step step --invariant safe --max-samples 20000 --max-steps 12 2>&1 | grep -q '\[ok\] No violation found' \
    || { echo "spec/app/owner_yes.qnt: invariant safe violated"; exit 1; }
  echo "owner_yes.qnt: safe holds"
fi
cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node \
  owner_dialog::tests:: -- --test-threads=4 2>&1
