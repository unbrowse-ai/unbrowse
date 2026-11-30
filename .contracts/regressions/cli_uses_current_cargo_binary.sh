#!/bin/sh
set -eu

# The Mac shares Cargo's build directory between jobs with different target directories.
# An integration test can be reused with an absolute binary path from a completed job.
if git grep -n -E 'env![[:space:]]*\([[:space:]]*"CARGO_BIN_EXE_' -- ':(glob)unbrowse-node/**/*.rs'; then
    echo "A Node integration test embeds the executable path at compilation."
    exit 1
else
    status=$?
    [ "$status" -eq 1 ] || exit "$status"
fi

echo "Node integration tests read executable paths when they run."
