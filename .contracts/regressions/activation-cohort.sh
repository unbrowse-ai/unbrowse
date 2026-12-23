#!/bin/sh
set -eu
cd unbrowse-telemetry
node --test --test-name-pattern='activation separates' test/store.test.mjs
