#!/bin/sh
set -eu
cd unbrowse-node
cargo test --locked -p unbrowse-node-app --bin unbrowse-node replay_never_answers_with_defaults_when_all_supplied_names_are_unknown
