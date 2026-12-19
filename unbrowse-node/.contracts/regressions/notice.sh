#!/bin/sh
set -eu
grep -q 'fn first_party_password_notice' app/src/browse.rs || { echo 'Missing multi-site notice classifier'; exit 1; }
cargo test --config profile.test.package.unbrowse-node-app.debug=0 --config profile.test.package.unbrowse-node-app.incremental=false --locked -p unbrowse-node-app --bin unbrowse-node -- outdated_notice retired_blocks_keychain >.contract-runs/archive-tests.log 2>&1 || { tail -30 .contract-runs/archive-tests.log; exit 1; }
grep 'test result: ok. 2 passed' .contract-runs/archive-tests.log
