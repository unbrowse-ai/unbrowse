#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."

# 1. Unit tests for Electron app discovery, resolution, launch args, and persistent session paths
OUT1="$(cargo test --manifest-path unbrowse-browser/cli/Cargo.toml electron::tests -- --nocapture 2>&1)"
echo "$OUT1"
echo "$OUT1" | grep -Eq "[1-9][0-9]* passed; 0 failed"

# 2. Verify CLI flags accept --electron and subcommand `electron list`
OUT2="$(cargo test --manifest-path unbrowse-browser/cli/Cargo.toml test_parse_electron -- --nocapture 2>&1)"
echo "$OUT2"
echo "$OUT2" | grep -Eq "[1-9][0-9]* passed; 0 failed"

echo "AGENT_BROWSER_ELECTRON_SESSIONS_OK"
