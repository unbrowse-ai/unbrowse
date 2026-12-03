#!/bin/sh
set -eu
tests=unbrowse-node/crates/learn/src/generated_tests.rs
if rg -n 'set_var\("UNBROWSE_GENERATE_MS"' "$tests"; then
    echo 'The timeout test changes the budget of every concurrently running proposer.'
    exit 1
fi
cargo test --locked --manifest-path unbrowse-node/Cargo.toml -p unbrowse-learn --lib generated::generated_tests
