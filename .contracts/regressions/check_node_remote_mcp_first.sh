#!/bin/bash
set -eu
cd "$(dirname "$0")/../../unbrowse-node"
test -f vendor/btls-sys/Cargo.toml || sh scripts/apply-tls-patch.sh
name=remote::tests::remote_mcp_first_choice_matches_the_peer
result=$(cargo test --locked -p unbrowse-node-app --bin unbrowse-node -- --exact "$name") || {
  printf '%s\n' "$result"
  exit 1
}
printf '%s\n' "$result" | grep -F "test $name ... ok"
