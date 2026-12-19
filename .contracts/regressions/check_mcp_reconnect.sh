#!/bin/sh
set -eu
cd "$(dirname "$0")/../../unbrowse-node"
test -f vendor/btls-sys/Cargo.toml || sh scripts/apply-tls-patch.sh
name=the_same_peer_answers_mcp_before_and_after_gateway_reconnect
result=$(cargo test --locked -p unbrowse-net --test gateway -- --exact "$name") || {
  printf '%s\n' "$result"
  exit 1
}
printf '%s\n' "$result"
printf '%s\n' "$result" | grep -Fq "test $name ... ok" || {
  echo "Missing proof that the same peer can answer an MCP request after a gateway reconnect" >&2
  exit 1
}
