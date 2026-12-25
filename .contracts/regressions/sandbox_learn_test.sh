#!/bin/sh
# Runs one learn-crate test that needs the page-code runtime (Node 25), and fails rather than skips when there is none:
# a sandbox test that returns early on a machine without the runtime passes having checked nothing.
# Usage: .contracts/regressions/sandbox_learn_test.sh <module::path::test_name>
set -u
here="$(cd "$(dirname "$0")" && pwd)"
kept="$HOME/.local/state/unbrowse-verify/runtime/node-v25.9.0-darwin-arm64/bin/node"
if [ -z "${SIGNING_PROGRAM:-}" ] && [ -x "$kept" ]; then
  export SIGNING_PROGRAM="$kept"
fi
export UNBROWSE_REQUIRE_SANDBOX=1
exec sh "$here/learn_test.sh" "$@"
