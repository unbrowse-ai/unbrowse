#!/bin/sh
# Verifies resolve_window_binary_with_fallbacks finds unbrowse-window in macOS .app bundle
# fallback directories when not beside the binary or on PATH.
set -eu
cd "$(dirname "$0")/../.."
[ -e unbrowse-node/vendor ] || ln -s "${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/vendor" unbrowse-node/vendor
export PATH="$HOME/.cargo/bin:$PATH" CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${UNBROWSE_CORE_MAIN:-$HOME/work/unbrowse-core}/unbrowse-node/target}"
cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node \
  hands::tests::open_window_missing_binary_refuses_immediately -- --test-threads=4 2>&1
