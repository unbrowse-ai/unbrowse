#!/usr/bin/env bash
# Standing regression check for PR C: full @cf/cloudflare/clef (27B only, rejecting clef-flash),
# optional x402 payment gate on Arc mainnet USDC (eip155:5042) & Base mainnet USDC (eip155:8453)
# with Members DO atomic nonce replay protection, Quint state machine, and bounded `unb act` loop.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

python3 - <<'PY'
import pathlib

clef = pathlib.Path("unbrowse-rpc/src/clef.js").read_text(encoding="utf-8")
assert '"@cf/cloudflare/clef"' in clef, "clef.js must bind full @cf/cloudflare/clef (27B)"
assert "clef-flash" not in clef or "reject" in clef.lower(), "clef.js must not serve clef-flash"
assert pathlib.Path("unbrowse-rpc/src/x402.js").is_file(), "missing unbrowse-rpc/src/x402.js"
assert pathlib.Path("unbrowse-rpc/spec/clef_x402.qnt").is_file(), "missing unbrowse-rpc/spec/clef_x402.qnt"

x402 = pathlib.Path("unbrowse-rpc/src/x402.js").read_text(encoding="utf-8")
for token in ("eip155:5042", "0x3600000000000000000000000000000000000000", "eip155:8453", "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"):
    assert token in x402, f"x402.js missing required settlement parameter: {token}"

unb = pathlib.Path("unbrowse-node/app/src/bin/unb.rs").read_text(encoding="utf-8")
assert '"act"' in unb, "unb.rs missing 'act' subcommand"
print("CLEF_X402_SOURCE_OK")
PY

if command -v quint >/dev/null 2>&1; then
  quint typecheck unbrowse-rpc/spec/clef_x402.qnt
  quint run --max-samples=200 --max-steps=20 --invariant=allInvariants unbrowse-rpc/spec/clef_x402.qnt
fi

(cd unbrowse-rpc && npm test)

out="$(cargo test --manifest-path unbrowse-node/Cargo.toml -p unbrowse-node-app --bin unb -- --exact \
  act::tests::parses_act_flags_and_bounds_steps \
  act::tests::builds_clef_request_with_full_model_and_typed_actions \
  act::tests::executes_typed_actions_and_stops_on_done_or_stuck \
  act::tests::attaches_x402_signature_on_402_retry 2>&1)"
printf '%s\n' "$out"
printf '%s\n' "$out" | grep -q "test result: ok\. 4 passed; 0 failed;"

echo "CLEF_X402_OK"
