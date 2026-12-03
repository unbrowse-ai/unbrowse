#!/usr/bin/env sh
set -eu
cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unbrowse-node -- \
  bounty the_calls_are_the_contracts the_agent_api_manifest_is_current the_manifest_is_what_the_node_carries
