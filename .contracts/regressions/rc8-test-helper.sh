#!/bin/sh
set -eu
cd unbrowse-node
cargo clippy --locked -p unbrowse-node-app --bin unbrowse-node -- -D warnings
cargo test --locked -p unbrowse-node-app --bin unbrowse-node a_page_the_node_can_pass_by_itself_never_goes_to_the_owner
