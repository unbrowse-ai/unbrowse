#!/bin/sh
# graph gateway.sign-in-asks: an app's sign-in asks the owner whenever the node can show a dialog, bounded, and a
# refusal says why. Runs the node's own unit test for it.
set -eu
cd "$(dirname "$0")/../.."
[ -e unbrowse-node/vendor ] || ln -s "${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/vendor" unbrowse-node/vendor
export PATH="$HOME/.cargo/bin:$PATH" CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/target}"
cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node \
  a_sign_in_asks_whenever_the_owner_can_be_shown_a_dialog_and_a_refusal_says_why 2>&1
