#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
ZIG=""
for cand in "$(command -v zig 2>/dev/null || true)" "$HOME/.local/zig/zig" "$HOME/tools/zig-aarch64-macos-0.17.0/zig" "$HOME/.local/opt/zig-0.17.0/zig"; do
  if [ -n "$cand" ] && [ -x "$cand" ]; then
    ZIG="$cand"
    break
  fi
done
test -n "$ZIG" || { echo "FAIL: zig not found"; exit 1; }

# Guard 1: Simple UI is the default when settings.advanced is unset (not true).
grep -q 'return s.advanced orelse false;' "$ROOT/unbrowse-node/window/src/app.zig" || {
  echo "FAIL: app.zig advanced() does not default to false (Simple UI)"
  exit 1
}

# Guard 2: No "More screens" button in Simple sidebar.
if grep -q '"More screens"' "$ROOT/unbrowse-node/window/src/shell.zig"; then
  echo "FAIL: shell.zig still renders More screens button in sidebar"
  exit 1
fi

# Guard 3: Simple Settings hides Advanced mode behind a collapsed disclosure.
grep -q 'if (a.settings_advanced)' "$ROOT/unbrowse-node/window/src/screens/settings.zig" || {
  echo "FAIL: settings.zig missing collapsed Advanced disclosure"
  exit 1
}

# Guard 4: Full Zig window test suite passes (including Simple UI & hidden Advanced toggle tests).
(cd "$ROOT/unbrowse-node/window" && "$ZIG" build test)
echo "WINDOW_SIMPLE_UI_ACCESS_OK"
