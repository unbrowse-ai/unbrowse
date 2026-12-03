#!/usr/bin/env python3
"""Standing regression check for decide.list-launch-and-use-to-own (coin.dev-buy + coin.use-to-own)."""

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]


def read(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def main() -> int:
    errors: list[str] = []

    wallet_rs = read("unbrowse-node/app/src/chain/wallet.rs")
    if not re.search(r"d\.pool.*d\.usdc|spender == d\.pool && token == d\.usdc", wallet_rs):
        errors.append("wallet.rs: spender_allowed does not allow d.pool for d.usdc only")

    chain_listing_rs = read("unbrowse-node/app/src/chain/listing.rs")
    if "pub async fn show_listings(" not in chain_listing_rs:
        errors.append("chain/listing.rs: missing pub async fn show_listings")

    listing_rs = read("unbrowse-node/app/src/listing.rs")
    if "chain::show_listings(" not in listing_rs:
        errors.append("listing.rs: post_pending does not credit listings on-chain via chain::show_listings")

    coins_rs = read("unbrowse-node/app/src/chain/coins.rs")
    for sym in (
        "pub const MIN_AUTO_SWAP_USDC",
        "pub struct AutoStakeInputs",
        "pub struct AutoStakePlan",
        "pub fn plan_auto_stake(",
        "swap_usdc_for_unb(",
        "pub async fn feedback_stake(",
    ):
        if sym not in coins_rs:
            errors.append(f"chain/coins.rs: missing {sym}")

    store_rs = read("unbrowse-node/app/src/store.rs")
    for sym in ("pub const COIN_FEEDBACK_STAKE_BPS", "pub coin_feedback_stake_bps: u32"):
        if sym not in store_rs:
            errors.append(f"store.rs: missing {sym}")

    judge_rs = read("unbrowse-node/app/src/api/judge.rs")
    if "feedback_stake(" not in judge_rs:
        errors.append("api/judge.rs: do_judge does not trigger feedback_stake on verdict right")
    if "route.fetched" not in judge_rs or "agent_read_route" not in judge_rs:
        errors.append("api/judge.rs: missing network route + per-agent content-read (agent_read_route) guard")

    money_rs = read("unbrowse-node/app/src/money.rs")
    if "pub unb_held:" not in money_rs:
        errors.append("money.rs: Money struct missing unb_held field")

    wallet_zig = read("unbrowse-node/window/src/screens/wallet.zig")
    if "unb_held" not in wallet_zig:
        errors.append("window/src/screens/wallet.zig: does not render UNB balance when held")

    main_rs = read("unbrowse-node/app/src/main.rs")
    if "unb_held" not in main_rs:
        errors.append("main.rs: CLI wallet/money output does not show UNB balance")

    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    print("LIST_LAUNCH_USE_TO_OWN_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
