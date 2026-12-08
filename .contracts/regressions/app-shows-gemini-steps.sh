#!/bin/sh
# The Agents screen gives Gemini its own tab: the custom app, the address, and the yes on this Mac.
set -eu
cd "$(dirname "$0")/../../unbrowse-node/window"
export PATH="$HOME/tools/zig-aarch64-macos-0.17.0:$PATH"
zig build test 2>&1
