#!/bin/sh
set -eu
test -s spec/app/index.md || { echo 'Missing retirement model'; exit 1; }
if command -v spec >/dev/null; then exec spec check . --frozen; fi
exec node "$HOME/work/vibestack/packages/vibestack/bin/spec.js" check . --frozen
