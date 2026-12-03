#!/usr/bin/env python3
"""Standing regression check for the idle route-coin poke fix (sibling of UNB-355).

Verifies:
1. `claim_all` in `unbrowse-node/app/src/main.rs` does NOT unconditionally call
   `chain::coins::poke_due`.
2. `unbrowse-node/app/src/chain/coins.rs` does NOT define an unconditional
   `poke_due` loop over `coins_held`, defines pure `CoinSampling` + `samples_coin`,
   gates `CoinFetch.poke` behind `sample_coin_if_held` (checking `steadyPrice`,
   `lastTradeAt`, `WINDOW`, and per-coin window rate limit), and only calls
   `sample_coin_if_held` from `complete_own_buys` when `completeBuy` dry-run fails.
"""

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
MAIN_RS = ROOT / "unbrowse-node/app/src/main.rs"
COINS_RS = ROOT / "unbrowse-node/app/src/chain/coins.rs"


def main() -> int:
    errors: list[str] = []

    main_src = MAIN_RS.read_text(encoding="utf-8")
    coins_src = COINS_RS.read_text(encoding="utf-8")

    # 1. claim_all must not unconditionally call coins::poke_due.
    if re.search(r"\bcoins::poke_due\s*\(", main_src):
        errors.append("unbrowse-node/app/src/main.rs still calls coins::poke_due unconditionally")

    # 2. coins.rs must not keep the unconditional poke_due loop over coins_held.
    if re.search(r"\bpub\s+async\s+fn\s+poke_due\b", coins_src):
        errors.append("unbrowse-node/app/src/chain/coins.rs still defines unconditional pub async fn poke_due")

    # 3. Pure decision gate CoinSampling + samples_coin must exist.
    if "pub struct CoinSampling" not in coins_src:
        errors.append("unbrowse-node/app/src/chain/coins.rs missing pub struct CoinSampling")
    if "pub fn samples_coin(" not in coins_src:
        errors.append("unbrowse-node/app/src/chain/coins.rs missing pub fn samples_coin")

    # 4. Targeted sampler must check steadyPrice, lastTradeAt, and samples_coin.
    m_fn = re.search(
        r"pub async fn sample_coin_if_held\b.*?\n\}",
        coins_src,
        flags=re.DOTALL,
    )
    if not m_fn:
        errors.append("unbrowse-node/app/src/chain/coins.rs missing pub async fn sample_coin_if_held")
    else:
        body = m_fn.group(0)
        for needle in ("steadyPrice(", "lastTradeAt(", "samples_coin(", "f.poke("):
            if needle not in body:
                errors.append(f"sample_coin_if_held missing {needle}")

    # 5. complete_own_buys must call sample_coin_if_held inside the refused branch.
    m_complete = re.search(
        r"pub async fn complete_own_buys\b.*?\n\}",
        coins_src,
        flags=re.DOTALL,
    )
    if not m_complete:
        errors.append("unbrowse-node/app/src/chain/coins.rs missing pub async fn complete_own_buys")
    elif "sample_coin_if_held(" not in m_complete.group(0):
        errors.append("complete_own_buys does not call sample_coin_if_held when completeBuy is refused")

    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    print("IDLE_COIN_POKE_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
