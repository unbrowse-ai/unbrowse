#!/usr/bin/env python3
"""Standing L1 source verifier for decide.bounty-launches-coin."""
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def main() -> int:
    cb = json.loads((ROOT / "unbrowse-node/app/contracts/CoinBounties.json").read_text())
    rc = json.loads((ROOT / "unbrowse-node/app/contracts/RouteCoins.json").read_text())
    rt = json.loads((ROOT / "unbrowse-node/app/contracts/runtime.json").read_text())

    abi_names = {item.get("name") for item in cb.get("abi", []) if isinstance(item, dict)}
    for forbidden in ("NoCoin", "coinAtSettle"):
        assert forbidden not in abi_names, f"CoinBounties.json ABI still contains {forbidden}"
    for required in ("confirm", "releaseByUse"):
        assert required in abi_names, f"CoinBounties.json ABI missing {required}"

    for name, art in (("RouteCoins", rc), ("CoinBounties", cb)):
        deployed = art["deployedBytecode"]["object"].removeprefix("0x")
        assert len(deployed) // 2 == rt["contracts"][name]["size"], (
            f"{name} deployedBytecode size mismatch vs runtime.json"
        )

    bounty_rs = (ROOT / "unbrowse-node/app/src/chain/bounty.rs").read_text()
    autobounty_rs = (ROOT / "unbrowse-node/app/src/autobounty.rs").read_text()
    assert "pub fn quote_opening_buy(" in bounty_rs, "bounty.rs missing quote_opening_buy"
    assert "pub async fn bounty_entry_unreleasable(" in bounty_rs, "bounty.rs missing bounty_entry_unreleasable"
    for stale in ("coinAtSettle", "coin_at_settle"):
        assert stale not in bounty_rs, f"bounty.rs still references {stale}"
        assert stale not in autobounty_rs, f"autobounty.rs still references {stale}"

    res = subprocess.run(
        [sys.executable, "-I", str(ROOT / "unbrowse-sdk/codegen/generate.py"), "--check"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    assert res.returncode == 0, f"SDK codegen --check failed:\n{res.stdout}\n{res.stderr}"

    print(
        f"BOUNTY_LAUNCHES_COIN_SOURCE_OK "
        f"RouteCoins={rt['contracts']['RouteCoins']['size']}B "
        f"CoinBounties={rt['contracts']['CoinBounties']['size']}B"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
