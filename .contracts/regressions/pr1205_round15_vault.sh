#!/usr/bin/env sh
set -eu
CARGO_TARGET_DIR=.contract-runs/learn-target CARGO_INCREMENTAL=0 \
CARGO_PROFILE_DEV_PACKAGE_UNBROWSE_NODE_APP_DEBUG=0 cargo test \
  --manifest-path unbrowse-node/Cargo.toml \
  -p unbrowse-node-app --bin unbrowse-node -- \
  a_session_reference_fills_its_own_site_through_fill_inputs
