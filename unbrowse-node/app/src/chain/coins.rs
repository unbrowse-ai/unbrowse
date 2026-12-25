//! Route coins (spec ch. 6 and 8; `unbrowse-settlement/src/coins/README.md`): every entry may have a coin traded
//! against UNB, a paid fetch buys it for its payer and stakes it, and staked, checked coins earn the entry's route share.
//!
//! What the node does, and doesn't:
//!
//! - **A fetch buys by itself.** Settlement sends a claimed line's route share to `CoinFetch`, which pays the coin's
//!   earlier stake and buys and stakes for the payer in the same claim (`coin.fetch-pays`, `-buys`, `-stakes`). The
//!   node sends nothing for it; it shows what its owner's wallets hold (`holdings`). A buy that couldn't run is parked
//!   for (coin, payer): the claim pass completes the owner's own (`complete_own_buys`), never anyone else's unless
//!   the owner turned `coin_complete_others` on, and samples a coin's price only when that is what refused such a buy
//!   (`samples_coin`), as it does for UNB's pool: an idle node pays for no sample. A route share Settlement held because
//!   its call failed is sent on for the owner's own payers (`LeanSettlement.sendHeld`).
//! - **The listing's first buy is on by default** (`decide.dev-buy-default-on`). Once an entry of the wallet's is first
//!   credited on chain (its first claim, R2.18: the contract launches no uncredited entry), the node launches its coin
//!   with `coin_dev_buy_bps` of the UNB the wallet holds then, 1% by default, and stakes what that buys for the owner
//!   (`launch_listed`). A wallet with no UNB launches nothing, and the route still lists. The owner changes the share or
//!   turns it off (`coin_dev_buy`); raising it past the default asks them.
//! - **Everything else is the owner's word.** A launch of another size (`launch`), a buy or a sale, a stake, an unstake
//!   request, a withdrawal, a claim of earnings and the exit delay a fetch stakes with (`set_fetch_delay`) are sent only
//!   when the owner asks (`coin.stake`: "a node buys, stakes or sells a coin only when its owner asks").
//! - **No write goes twice.** A launch, a buy, a sale, a stake and an unstake request are signed and kept before they
//!   go (`inflight`), each under its own key, and nothing of that key is sent while one may still land.
//! - **Allowances only to verified contracts, for the exact amount.** UNB goes only to the deployment's `RouteCoins`
//!   and `CoinBounties`, a coin only to `RouteCoins` and `CoinStakes` (`wallet::spender_allowed`,
//!   `wallet::coin_spender_allowed`), and a coin only once it is proven a clone of the deployment's verified
//!   implementation at the address its entry predicts (`verify_coin`). Each allowance is taken back after its write.
//! - **Rank is read here and computed in `rank::coin`.** The stake book is rebuilt from CoinStakes' own events
//!   (`stake_book`), up to the head the node followed; each coin's market is read at that head (`market`); ranks are
//!   kept for `RANK_TTL` (`ranks`), since a pick reads them many times a second and the chain moves once a block.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::LazyLock;

use alloy::primitives::B256;
use alloy::sol_types::{SolCall, SolEvent, SolValue};

use super::*;
use crate::inflight::{self, Settled};
use crate::rank::coin::{Market, Rank, StakeBook, StakeEvent};

/// The coin contracts' bindings, each in a module of its own: two of them name v4's `PoolKey`, and the stakes' and the
/// bounties' structs live in their interfaces' namespaces.
pub(crate) mod abi {
    pub mod route_coins {
        alloy::sol!(
            /// The factory and every coin's curve, its permanent market (`RouteCoins.sol`).
            #[sol(rpc)]
            #[allow(clippy::too_many_arguments)]
            RouteCoins,
            "contracts/RouteCoins.json"
        );
    }
    pub mod stakes {
        alloy::sol!(
            /// Staked coins in lots, checks, the latest-passed flag, and what stake earns (`CoinStakes.sol`).
            #[sol(rpc)]
            #[allow(clippy::too_many_arguments)]
            CoinStakes,
            "contracts/CoinStakes.json"
        );
    }
    pub mod fetch {
        alloy::sol!(
            /// What a claimed line's route share does (`CoinFetch.sol`).
            #[sol(rpc)]
            #[allow(clippy::too_many_arguments)]
            CoinFetch,
            "contracts/CoinFetch.json"
        );
    }
    pub mod bounties {
        alloy::sol!(
            /// Bounties as limit orders, released by the poster's confirmation or by use (`CoinBounties.sol`).
            #[sol(rpc)]
            #[allow(clippy::too_many_arguments)]
            CoinBounties,
            "contracts/CoinBounties.json"
        );
    }
}
pub use abi::bounties::CoinBounties;
pub use abi::fetch::CoinFetch;
pub use abi::route_coins::RouteCoins;
pub use abi::stakes::CoinStakes;

sol! {
    /// One entry's coin: OpenZeppelin's ERC-20, cloned per entry, with its entry as the clone's argument.
    #[sol(rpc)]
    interface RouteCoin {
        function entryId() external view returns (bytes32);
        function balanceOf(address who) external view returns (uint256);
        function allowance(address owner, address spender) external view returns (uint256);
        function approve(address spender, uint256 amount) external returns (bool);
        function totalSupply() external view returns (uint256);
    }
}

// ---- the deployment's numbers ----

/// The route-coin numbers a deployment is made with and a node holds a live one to (`protocol/params.toml
/// [route_coin]`, the constructor immutables `script/DeployCoins.s.sol` names): one statement of each, which
/// `papers/params_check.py` can pin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoinParams {
    /// `route_coin.supply`, whole coins.
    pub supply: u64,
    /// `route_coin.virtual_unb`, whole UNB.
    pub virtual_unb: u64,
    /// `route_coin.trade_fee`, basis points.
    pub trade_fee_bps: u64,
    /// `route_coin.snipe_start`, basis points.
    pub snipe_start_bps: u64,
    /// `route_coin.snipe_window`, seconds.
    pub snipe_window: u64,
    /// `route_coin.unstake_delay`: `CoinStakes.DEFAULT_DELAY`, seconds.
    pub unstake_delay: u64,
    /// `route_coin.bounty_lister_share`, basis points.
    pub bounty_lister_share_bps: u64,
    /// `route_coin.bounty_use_cap`, basis points.
    pub bounty_use_cap_bps: u64,
}

/// `protocol/params.toml [route_coin]`.
pub const ROUTE_COIN: CoinParams = CoinParams {
    supply: 1_000_000_000,
    virtual_unb: 30_000_000,
    trade_fee_bps: 100,
    snipe_start_bps: 5_000,
    snipe_window: 300,
    unstake_delay: crate::rank::coin::DEFAULT_EXIT_DELAY,
    bounty_lister_share_bps: 5_000,
    bounty_use_cap_bps: 500,
};

/// The numbers a deploy gives the coin contracts that `params.toml` doesn't have (proposed in `DeployCoins.s.sol`, the
/// owner's to set): `CoinFetch.WINDOW`, `MAX_DRIFT_BPS` and `FETCH_GAS`.
pub const FETCH_WINDOW: u64 = 900;
pub const FETCH_MAX_DRIFT_BPS: u64 = 100;
pub const FETCH_GAS: u64 = 1_500_000;

/// How long a trade the node sends may wait to be mined before the contract refuses it (CL-03), in seconds.
pub const TRADE_DEADLINE: u64 = 600;
/// The most a buy or a sale the owner asks for may come out worse than its quote at the followed head, in basis points.
pub const TRADE_SLIPPAGE_BPS: u64 = 100;

#[cfg(test)]
fn whole_units(n: u64) -> U256 {
    U256::from(n) * U256::from(10u64).pow(U256::from(18u64))
}

/// The coin contracts' error when a deployment names none: one made before route coins, which this node doesn't run.
pub(crate) fn no_coins() -> String {
    "this deployment has no route-coin contracts: it is from before route coins, which this node no longer runs".into()
}

fn coins_of(d: &Deployment) -> Result<Coins, String> {
    if d.coins.named() {
        Ok(d.coins)
    } else {
        Err(no_coins())
    }
}

// ---- a coin is a clone of the verified implementation ----

/// The code every route coin runs: OpenZeppelin 5.7's minimal proxy with immutable arguments
/// (`Clones.cloneDeterministicWithImmutableArgs`), delegating to `implementation`, with the entry id as its one argument
/// (`abi.encode(entryId)`).
pub fn clone_runtime(implementation: Address, entry: B256) -> Vec<u8> {
    [&alloy::hex!("363d3d373d3d3d363d73")[..], implementation.as_slice(), &alloy::hex!("5af43d82803e903d91602b57fd5bf3")[..], entry.as_slice()].concat()
}

/// The creation code `RouteCoins` deploys a coin with (`Clones._cloneCodeWithImmutableArgs`): a header that returns
/// the runtime above.
pub fn clone_creation(implementation: Address, entry: B256) -> Vec<u8> {
    let len = (32u16 + 0x2d).to_be_bytes();
    [&[0x61u8][..], &len[..], &alloy::hex!("3d81600a3d39f3")[..], &clone_runtime(implementation, entry)[..]].concat()
}

/// Where `entry`'s coin is, launched or not (`coin.per-entry`): `CREATE2(route_coins, salt = entry)` over the clone's
/// creation code. Computed here, never read from an RPC.
pub fn coin_address(route_coins: Address, implementation: Address, entry: B256) -> Address {
    route_coins.create2(entry, keccak256(clone_creation(implementation, entry)))
}

/// A route coin the node proved is its entry's: the clone of the deployment's verified implementation, at the address
/// its entry predicts under the deployment's verified factory. Only `verify_coin` makes one, and nothing approves or
/// trades a coin without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedCoin {
    pub coin: Address,
    pub entry: B256,
}

/// A `VerifiedCoin` for a test that needs one without a chain.
#[cfg(test)]
pub(crate) fn test_verified(coin: Address, entry: B256) -> VerifiedCoin {
    VerifiedCoin { coin, entry }
}

/// Whether `code` is `entry`'s coin's: a clone of `implementation` and nothing else.
pub fn is_clone_of(code: &[u8], implementation: Address, entry: B256) -> bool {
    code == clone_runtime(implementation, entry).as_slice()
}

/// `entry`'s coin, once it is launched and its code at the final block is the clone of the deployment's verified
/// implementation at the address its entry predicts (`coin_address`). An error for an entry with no coin yet.
pub async fn verify_coin(p: &impl Provider, d: &Deployment, entry: B256) -> Result<VerifiedCoin, String> {
    let c = coins_of(d)?;
    let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
    let code = p.get_code_at(coin).block_id(crate::rpc::SETTLED).await.map_err(|e| e.to_string())?;
    if code.is_empty() {
        return Err(format!("entry {entry:#x} has no coin yet"));
    }
    if !is_clone_of(&code, c.route_coin_implementation, entry) {
        return Err(format!("the code at {coin:#x}, where entry {entry:#x}'s coin goes, isn't a clone of the deployment's route coin, so the node won't trade or approve it"));
    }
    Ok(VerifiedCoin { coin, entry })
}

/// The coin at `coin`, by the entry `RouteCoins` says it is for, verified as `verify_coin` verifies it: the address
/// must be the one that entry predicts, so an RPC that names another entry names no coin.
pub async fn verify_coin_at(p: &impl Provider, d: &Deployment, coin: Address) -> Result<VerifiedCoin, String> {
    let c = coins_of(d)?;
    let entry = RouteCoins::new(c.route_coins, p).entryOf(coin).call().await.map_err(|e| e.to_string())?;
    if entry == B256::ZERO {
        return Err(format!("{coin:#x} is no route coin of this deployment"));
    }
    let v = verify_coin(p, d, entry).await?;
    if v.coin != coin {
        return Err(format!("{coin:#x} isn't where entry {entry:#x}'s coin goes"));
    }
    Ok(v)
}

// ---- reading at the followed head ----

/// The block a reading of this operation is made at: the head the node followed (`rpc::Head`), never one an RPC names
/// on its own.
fn head_block(head: &crate::rpc::Head) -> Result<alloy::eips::BlockId, String> {
    match head.followed {
        Some((at, _)) => Ok(alloy::eips::BlockId::number(at)),
        None => Err("the node can't follow the chain to a finalized head just now".into()),
    }
}

/// A typed reading at the followed head: checked against the second RPC when one stands behind the head
/// (`Head::call`), otherwise the one RPC's reading of that same block.
pub(crate) async fn read_at<P: Provider, C: SolCall>(head: &crate::rpc::Head, p: &P, to: Address, call: &C) -> Result<C::Return, String> {
    if let Some(r) = head.call(p, to, call).await? {
        return Ok(r);
    }
    let at = head_block(head)?;
    let req = alloy::rpc::types::TransactionRequest::default().to(to).input(call.abi_encode().into());
    let got = p.call(req).block(at).await.map_err(|e| e.to_string())?;
    C::abi_decode_returns(&got).map_err(|e| e.to_string())
}

/// The timestamp of the followed head's block.
async fn head_time(head: &crate::rpc::Head, p: &impl Provider) -> Result<(u64, u64), String> {
    let Some((at, _)) = head.followed else { return Err("the node can't follow the chain to a finalized head just now".into()) };
    let b = p.get_block_by_number(at.into()).await.map_err(|e| e.to_string())?.ok_or("the followed head's block isn't there")?;
    Ok((at, b.header.timestamp))
}

// ---- writes that must not go twice ----

/// Whether a write of `key` may go now: none of it is out. One that landed and wasn't counted yet is let go and said,
/// never sent again on the owner's behalf: the owner asks again for another.
async fn clear_to_send(p: &impl Provider, key: &str) -> Result<(), String> {
    match inflight::settle(p, key).await? {
        Settled::Clear => Ok(()),
        Settled::Waiting(s) => Err(format!("an earlier {} ({:#x}) isn't mined yet, so nothing more was sent: the node looks at it again each pass", s.what, s.tx)),
        Settled::Landed(s, r) => {
            inflight::done(key)?;
            Err(format!("an earlier {} landed ({}), so nothing more was sent; ask again for another", s.what, tx_hash(&r)))
        }
    }
}

/// What a kept write's key is for each coin write: one of each out at a time, per coin (a launch, per entry).
pub fn coin_key(what: &str, of: impl std::fmt::LowerHex) -> String {
    format!("coin {what} {of:#x}")
}

/// The block time a trade sent now must be mined by.
async fn deadline(p: &impl Provider) -> Result<U256, String> {
    let b = p.get_block_by_number(alloy::eips::BlockNumberOrTag::Latest).await.map_err(|e| e.to_string())?.ok_or("no latest block")?;
    Ok(U256::from(b.header.timestamp + TRADE_DEADLINE))
}

/// `amount` less the slippage the owner accepts.
pub fn at_least(amount: U256) -> U256 {
    amount * U256::from(10_000 - TRADE_SLIPPAGE_BPS) / U256::from(10_000u64)
}

/// What a coin write did, for the owner.
#[derive(Clone, Debug, Serialize)]
pub struct CoinDone {
    pub tx: String,
    pub coin: String,
    pub entry: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
}

/// `coin.launch`: deploys `entry`'s coin with the owner's first buy of `unb` UNB, untaxed, for the owner. Only the
/// entry's credited contributor may (R2.18), so only an entry this node's wallet is credited with; the node launches
/// when the owner asks, and with the listing's first buy (`coin_dev_buy_bps`, `launch_listed`).
pub async fn launch(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, unb: f64) -> Result<CoinDone, String> {
    if !(unb > 0.0) {
        return Err("a launch is the coin's first buy: name some UNB above zero".into());
    }
    launch_units(chain, keys, entry, unb_units(unb), None).await.map(|(done, _)| done)
}

/// What a launch says when the curve sells nothing for the UNB it was given: too little to buy one unit of the coin.
pub const SELLS_NOTHING: &str = "that is too little UNB for the coin's curve to sell anything for";

/// Whether a launch was refused for buying nothing (`NothingBought`, `ZeroAmount`): too little UNB, not a fault.
fn sells_nothing(e: &alloy::contract::Error) -> bool {
    use alloy::sol_types::SolError;
    e.as_revert_data().is_some_and(|d| d.starts_with(&RouteCoins::NothingBought::SELECTOR) || d.starts_with(&RouteCoins::ZeroAmount::SELECTOR))
}

/// The coins `to` got from `coin` in `receipt`, and the UNB that bought them (`RouteCoins.Bought`).
fn bought_in(receipt: &alloy::rpc::types::TransactionReceipt, coin: Address, to: Address) -> Option<(U256, U256)> {
    receipt.inner.logs().iter().filter_map(|l| RouteCoins::Bought::decode_log(&l.inner).ok()).find(|b| b.coin == coin && b.to == to).map(|b| (b.unbIn, b.coinsOut))
}

/// A launch of `units` UNB: what it did and the coins it bought. Like every trade the node sends it carries a deadline
/// and a least it takes, the launch quoted by running it at the head less `TRADE_SLIPPAGE_BPS`; the UNB is approved
/// exactly to the deployment's verified `RouteCoins` and taken back after. `told`, when set, is the note the owner's
/// activity says it with.
async fn launch_units(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, units: U256, told: Option<String>) -> Result<(CoinDone, U256), String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if units.is_zero() {
        return Err(SELLS_NOTHING.into());
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let head = crate::rpc::Head::follow(&p).await?;
    let e = read_at(&head, &p, d.settlement, &LeanSettlement::entryCall { entryId: entry }).await?;
    if e.contributor != me || !e.live {
        return Err(format!("only the credited contributor of a live entry launches its coin, and entry {entry:#x} isn't this wallet's live entry"));
    }
    let rc = RouteCoins::new(c.route_coins, &p);
    if read_at(&head, &p, c.route_coins, &RouteCoins::coinOfCall { entryId: entry }).await? != Address::ZERO {
        return Err(format!("entry {entry:#x} already has its coin"));
    }
    let key = coin_key("launch", entry);
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    let unb = unb_f(units);
    approve(&p, &d, c.route_coins, d.unb, me, units).await?;
    let until = deadline(&p).await?;
    // The coin's first trade, in the transaction that deploys it, quoted by running it at the head.
    let quoted = match rc.launch(entry, units, U256::from(1u64), until, me).call().await {
        Ok(r) => r.coinsOut,
        Err(e) => {
            take_back_allowance(&p, c.route_coins, d.unb, me).await?;
            return Err(if sells_nothing(&e) { SELLS_NOTHING.into() } else { format!("the launch would be refused: {e}") });
        }
    };
    let call = rc.launch(entry, units, at_least(quoted).max(U256::from(1u64)), until, me);
    let watch = (c.route_coins, rc.coinOf(entry).calldata().clone());
    let sent: Result<_, String> = async { Ok(crate::rpc::once!(call, &key, unb, None, watch, "launching a route coin")) }.await;
    allowance_after(&p, &sent, c.route_coins, d.unb, me, "the launch it was for may still land").await?;
    let receipt = sent?;
    inflight::done(&key)?;
    if !receipt.status() {
        return Err("launching the coin was reverted".into());
    }
    let tx = tx_hash(&receipt);
    let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
    let bought = bought_in(&receipt, coin, me).map(|(_, coins)| coins).unwrap_or(quoted);
    let note = told.unwrap_or_else(|| format!("the coin of entry {entry:#x}, with your first buy"));
    log("Launched a route coin", "coin", Some(unb), &tx, Some(note));
    Ok((CoinDone { tx, coin: format!("{coin:#x}"), entry: format!("{entry:#x}"), amount: Some(unb) }, bought))
}

/// Takes back what is left of an allowance once the write it was for is over, or keeps it owed when that write may
/// still land and pull it.
async fn allowance_after<T>(p: &(impl Provider + WalletProvider<Wallet = crate::rpc::NodeWallet>), sent: &Result<T, String>, spender: Address, token: Address, me: Address, why: &str) -> Result<(), String> {
    if sent.as_ref().err().is_none_or(|e| !crate::rpc::unsettled(e)) {
        take_back_allowance(p, spender, token, me).await
    } else {
        note_pending_reset(spender, token, why)
    }
}

/// Buys `entry`'s coin with `unb` of the owner's UNB, on its curve, for at least its quote
/// at the followed head less `TRADE_SLIPPAGE_BPS`. The owner's word only (`coin.stake`).
pub async fn buy(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, unb: f64) -> Result<CoinDone, String> {
    if !(unb > 0.0) {
        return Err("name some UNB above zero to buy with".into());
    }
    buy_units(chain, keys, entry, unb_units(unb), "buy", true, None).await.map(|(done, _)| done)
}

/// Buys `entry`'s coin with exact `units` UNB, returning the completed write and the exact coin units bought.
/// `key_kind` separates manual buys (`"buy"`, unstaked) from automated feedback buys (`"feedback-buy"`, staked) in `inflight`.
/// When `clear_inflight` is false, the caller clears `inflight::done` only after durably persisting the bought units.
async fn buy_units(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, units: U256, key_kind: &str, clear_inflight: bool, note: Option<String>) -> Result<(CoinDone, U256), String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if units.is_zero() {
        return Err("name some UNB above zero to buy with".into());
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let v = verify_coin(&p, &d, entry).await?;
    let head = crate::rpc::Head::follow(&p).await?;
    let unb = unb_f(units);
    let q = read_at(&head, &p, c.route_coins, &RouteCoins::quoteBuyCall { coin: v.coin, unbIn: units }).await?;
    if q.coinsOut.is_zero() {
        return Err("the coin sells nothing for that now (too little UNB)".into());
    }
    let key = coin_key(key_kind, v.coin);
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    approve(&p, &d, c.route_coins, d.unb, me, units).await?;
    let rc = RouteCoins::new(c.route_coins, &p);
    let call = rc.buy(v.coin, units, at_least(q.coinsOut), deadline(&p).await?, me);
    let watch = (v.coin, RouteCoin::new(v.coin, &p).balanceOf(me).calldata().clone());
    let sent: Result<_, String> = async { Ok(crate::rpc::once!(call, &key, unb, None, watch, "buying a route coin")) }.await;
    allowance_after(&p, &sent, c.route_coins, d.unb, me, "the buy it was for may still land").await?;
    let receipt = sent?;
    if !receipt.status() {
        inflight::done(&key)?;
        return Err("buying the coin was reverted".into());
    }
    if clear_inflight {
        inflight::done(&key)?;
    }
    let tx = tx_hash(&receipt);
    let bought = bought_in(&receipt, v.coin, me).map(|(_, coins)| coins).unwrap_or(q.coinsOut);
    let told = note.unwrap_or_else(|| format!("about {:.4} coins of entry {entry:#x}, held unstaked until you stake them", unb_f(bought)));
    log("Bought a route coin", "coin", Some(unb), &tx, Some(told));
    Ok((CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: Some(unb_f(bought)) }, bought))
}

/// Sells `coins` of the owner's unstaked coins of `entry`, for at least the quote at the followed head less
/// `TRADE_SLIPPAGE_BPS`. The owner's word only.
pub async fn sell(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, coins: f64) -> Result<CoinDone, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if !(coins > 0.0) {
        return Err("name some coins above zero to sell".into());
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let v = verify_coin(&p, &d, entry).await?;
    let head = crate::rpc::Head::follow(&p).await?;
    let units = unb_units(coins);
    let held = read_at(&head, &p, v.coin, &RouteCoin::balanceOfCall { who: me }).await?;
    if held < units {
        return Err(format!("this wallet holds {} unstaked coins of that entry; ask for its unstake first for more", unb_f(held)));
    }
    let q = read_at(&head, &p, c.route_coins, &RouteCoins::quoteSellCall { coin: v.coin, coinsIn: units }).await?;
    if q.unbOut.is_zero() {
        return Err("selling that many returns nothing now".into());
    }
    let key = coin_key("sell", v.coin);
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    approve_coin(&p, &d, c.route_coins, &v, me, units).await?;
    let rc = RouteCoins::new(c.route_coins, &p);
    let call = rc.sell(v.coin, units, at_least(q.unbOut), deadline(&p).await?, me);
    let watch = (v.coin, RouteCoin::new(v.coin, &p).balanceOf(me).calldata().clone());
    let sent: Result<_, String> = async { Ok(crate::rpc::once!(call, &key, coins, None, watch, "selling a route coin")) }.await;
    allowance_after(&p, &sent, c.route_coins, v.coin, me, "the sale it was for may still land").await?;
    let receipt = sent?;
    inflight::done(&key)?;
    if !receipt.status() {
        return Err("selling the coin was reverted".into());
    }
    let tx = tx_hash(&receipt);
    log("Sold a route coin", "coin", Some(unb_f(q.unbOut)), &tx, Some(format!("{coins} coins of entry {entry:#x}")));
    Ok(CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: Some(unb_f(q.unbOut)) })
}

/// Stakes `coins` of the owner's unstaked coins of `entry` in its lot of exit `delay` seconds (`coin.stake`,
/// `rank.exit-delay`): it earns from the next epoch close once the wallet has checked the entry, and counts in rank by
/// its delay while the wallet's own latest call on the entry passed.
pub async fn stake(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, coins: f64, delay: u64) -> Result<CoinDone, String> {
    if !(coins > 0.0) {
        return Err("stake some coins above zero, with an exit delay from 1 second to 2^32 − 1".into());
    }
    stake_units(chain, keys, entry, unb_units(coins), delay).await
}

/// `stake`, of `units` of the coin.
async fn stake_units(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, units: U256, delay: u64) -> Result<CoinDone, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if units.is_zero() || delay == 0 || delay > u32::MAX as u64 {
        return Err("stake some coins above zero, with an exit delay from 1 second to 2^32 − 1".into());
    }
    let coins = unb_f(units);
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let v = verify_coin(&p, &d, entry).await?;
    let head = crate::rpc::Head::follow(&p).await?;
    let held = read_at(&head, &p, v.coin, &RouteCoin::balanceOfCall { who: me }).await?;
    if held < units {
        return Err(format!("this wallet holds {} unstaked coins of that entry", unb_f(held)));
    }
    let key = coin_key("stake", v.coin);
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    approve_coin(&p, &d, c.coin_stakes, &v, me, units).await?;
    let st = CoinStakes::new(c.coin_stakes, &p);
    let call = st.stake(v.coin, units, delay);
    let watch = (c.coin_stakes, st.lotsOf(v.coin, me).calldata().clone());
    let sent: Result<_, String> = async { Ok(crate::rpc::once!(call, &key, coins, None, watch, "staking a route coin")) }.await;
    allowance_after(&p, &sent, c.coin_stakes, v.coin, me, "the stake it was for may still land").await?;
    let receipt = sent?;
    inflight::done(&key)?;
    if !receipt.status() {
        return Err("staking the coin was reverted".into());
    }
    let tx = tx_hash(&receipt);
    log("Staked a route coin", "coin", None, &tx, Some(format!("{coins} coins of entry {entry:#x}, exit delay {delay} s; they earn from the next epoch close")));
    Ok(CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: Some(coins) })
}

/// Asks `coins` back from the owner's lot of exit `delay` in `entry`'s coin: they stop earning and counting at once and
/// come back after the lot's delay (`withdraw`).
pub async fn request_unstake(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, delay: u64, coins: f64) -> Result<CoinDone, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if !(coins > 0.0) {
        return Err("ask back some coins above zero".into());
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let v = verify_coin(&p, &d, entry).await?;
    let head = crate::rpc::Head::follow(&p).await?;
    let lots = read_at(&head, &p, c.coin_stakes, &CoinStakes::lotsOfCall { coin: v.coin, wallet: me }).await?;
    let Some(lot) = lots.iter().find(|l| l.delay == delay) else { return Err(format!("this wallet has no lot of exit delay {delay} s in that coin")) };
    // The owner names coins as a decimal, which carries about 15 digits of a lot counted to 18: asking for "all of it"
    // as the node showed it can come out a few units over. Within a billionth of the lot, it is the lot.
    let have = lot.earning + lot.pending;
    let asked = unb_units(coins);
    let units = if asked > have && asked - have <= have / U256::from(1_000_000_000u64) { have } else { asked };
    if have < units {
        return Err(format!("that lot holds {} staked coins", unb_f(have)));
    }
    let key = format!("{} {delay}", coin_key("unstake", v.coin));
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    let st = CoinStakes::new(c.coin_stakes, &p);
    let call = st.requestUnstake(v.coin, delay, units);
    let watch = (c.coin_stakes, st.lotsOf(v.coin, me).calldata().clone());
    let receipt = crate::rpc::once!(call, &key, coins, None, watch, "asking route coins back");
    inflight::done(&key)?;
    if !receipt.status() {
        return Err("asking the coins back was reverted".into());
    }
    let tx = tx_hash(&receipt);
    log("Asked route coins back", "coin", None, &tx, Some(format!("{coins} coins of entry {entry:#x}; they stop earning now and come back after {delay} s")));
    Ok(CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: Some(coins) })
}

/// Takes back the owner's coins asked back from its lot of exit `delay`, once ready. A second asks for nothing.
pub async fn withdraw_coins(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, delay: u64) -> Result<CoinDone, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = as_signer(owner_signer(keys)?).await?;
    let v = verify_coin(&p, &d, entry).await?;
    let st = CoinStakes::new(c.coin_stakes, &p);
    let call = st.withdraw(v.coin, delay);
    call.call().await.map_err(|e| format!("nothing of that lot is ready to come back yet: {e}"))?;
    let tx = send!(call, "taking back unstaked route coins");
    log("Took back unstaked route coins", "coin", None, &tx, Some(format!("from entry {entry:#x}'s coin")));
    Ok(CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: None })
}

/// Claims what the owner's stake in `entry`'s coin earned: USDC from fetches (`coin.claims`). A second claims nothing.
pub async fn claim_earned(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256) -> Result<CoinDone, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let v = verify_coin(&p, &d, entry).await?;
    let st = CoinStakes::new(c.coin_stakes, &p);
    let owed = st.owedOf(v.coin, me).call().await.map_err(|e| e.to_string())?;
    if owed.is_zero() {
        return Err("that coin's stake has earned nothing to claim yet".into());
    }
    let tx = send!(st.claim(v.coin), "claiming a route coin's earnings");
    log("Claimed a route coin's earnings", "coin", None, &tx, Some(format!("{} USDC from entry {entry:#x}'s coin", d.usdc_f(owed))));
    Ok(CoinDone { tx, coin: format!("{:#x}", v.coin), entry: format!("{entry:#x}"), amount: Some(d.usdc_f(owed)) })
}

/// Sets the exit delay a fetch's or a bounty's stake for the owner's wallet uses (`coin.fetch-stakes`:
/// `CoinStakes.setFetchDelay`). The contract's default until set is `route_coin.unstake_delay`.
pub async fn set_fetch_delay(chain: &Chain, keys: &(dyn KeyStore + Sync), delay: u64) -> Result<String, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    if delay == 0 || delay > u32::MAX as u64 {
        return Err("an exit delay is from 1 second to 2^32 − 1".into());
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let tx = send!(CoinStakes::new(c.coin_stakes, &p).setFetchDelay(delay), "setting the exit delay fetches stake with");
    log("Set the exit delay your fetches stake with", "coin", None, &tx, Some(format!("{delay} s")));
    Ok(tx)
}

/// Whether a failed call on an entry clears its payer's latest-passed flag (`rank.counted-stake`): only while the flag
/// is set and the payer has coins in the entry's coin staked and not asked back, the coins the flag lets count in `Q`.
/// A payer with no such stake changes no rank by reporting, so it spends no gas on it.
pub fn report_due(latest_passed: bool, staked: U256) -> bool {
    latest_passed && !staked.is_zero()
}

/// The (entry, payer, epoch) reports this node has sent, so a route failing many times in an epoch is reported once.
/// Only the current epoch's are kept.
fn reported() -> std::sync::MutexGuard<'static, (u64, BTreeSet<(B256, Address)>)> {
    static SENT: std::sync::OnceLock<std::sync::Mutex<(u64, BTreeSet<(B256, Address)>)>> = std::sync::OnceLock::new();
    SENT.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether `(entry, payer)` is still to be reported in `epoch`, marking it as reported if so.
pub fn first_report(entry: B256, payer: Address, epoch: u64) -> bool {
    let mut sent = reported();
    if sent.0 != epoch {
        *sent = (epoch, BTreeSet::new());
    }
    sent.1.insert((entry, payer))
}

/// After a failed call on `entry`, clears the owner wallet's latest-passed flag there (`CoinStakes.reportFailed`), so
/// its stake stops counting in the entry's `Q` until its next passed paid call. A failed line pays nobody and is never
/// claimed (`decide.failed-fetch-always-free`, `served::stale_failures`), so without this nothing on the chain ever
/// clears the flag and a broken route keeps its rank. Reporting costs gas only: what stake earns follows `checked`, not
/// the flag. `None` when there is nothing to clear: no coin, no flag set, or no counted stake.
pub async fn report_failed(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256) -> Result<Option<String>, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    // An entry with no coin has no stake to count.
    let Ok(v) = verify_coin(&p, &d, entry).await else { return Ok(None) };
    let st = CoinStakes::new(c.coin_stakes, &p);
    let latest = st.latestPassed(entry, me).call().await.map_err(|e| e.to_string())?;
    let lots = st.lotsOf(v.coin, me).call().await.map_err(|e| e.to_string())?;
    // Coins asked back already count for nothing (`rank::coin::counted_stake`).
    let staked = lots.iter().fold(U256::ZERO, |a, l| a + l.earning + l.pending);
    if !report_due(latest.passed, staked) {
        return Ok(None);
    }
    let tx = send!(st.reportFailed(entry), "reporting a failed call on a route you hold stake in");
    log(
        "Reported a failed call on a route you hold stake in",
        "coin",
        None,
        &tx,
        Some(format!("Your stake in entry {entry:#x}'s coin stops counting in its rank until your next paid call there passes; it still earns")),
    );
    Ok(Some(tx))
}

/// The exit delay a fetch's stake for the owner uses now, in seconds.
pub async fn fetch_delay(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<u64, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = ProviderBuilder::new().connect_http(url());
    CoinStakes::new(c.coin_stakes, &p).fetchDelayOf(owner_signer(keys)?.address()).call().await.map_err(|e| e.to_string())
}

/// Takes what `coin.split`'s fallback owes the owner as a credited contributor: route shares of lines on its entries
/// that had no coin, or a part too small to buy (`CoinFetch.withdraw`).
pub async fn withdraw_owed(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<Option<String>, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let f = CoinFetch::new(c.coin_fetch, &p);
    let owed = f.owedOf(me).call().await.map_err(|e| e.to_string())?;
    if owed.is_zero() {
        return Ok(None);
    }
    let tx = send!(f.withdraw(), "taking route shares owed to the contributor");
    log("Took route shares owed to you", "coin", None, &tx, Some(format!("{} USDC from lines on your entries that had no coin to buy", d.usdc_f(owed))));
    Ok(Some(tx))
}

// ---- the claim pass ----

/// The payers whose parked buys the node completes: the owner's wallet and every wallet the owner's agents pay from.
pub fn own_payers(keys: &(dyn KeyStore + Sync)) -> Result<BTreeSet<Address>, String> {
    let mut out = BTreeSet::new();
    out.insert(owner_signer(keys)?.address());
    for a in crate::agents::list() {
        for (_, w) in &a.payers {
            if let Some(w) = w.as_deref().and_then(|w| w.parse::<Address>().ok()) {
                out.insert(w);
            }
        }
    }
    Ok(out)
}

/// Whether the node completes a buy parked for `payer`: its owner's own, or anyone's when the owner said so
/// (`coin_complete_others`).
pub fn completes_for(payer: Address, own: &BTreeSet<Address>, others: bool) -> bool {
    own.contains(&payer) || others
}

/// Completes buys a fetch parked (`CoinFetch.completeBuy`): the owner's own payers', and anyone's when
/// `coin_complete_others` is on. Each is tried first as a call, so one that still can't buy costs nothing. Answers the
/// transactions sent.
pub async fn complete_own_buys(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<Vec<String>, String> {
    let d = chain.deployed()?;
    let Ok(c) = coins_of(&d) else { return Ok(Vec::new()) };
    let own = own_payers(keys)?;
    let others = store::load_settings().coin_complete_others;
    let p = as_signer(owner_signer(keys)?).await?;
    let f = CoinFetch::new(c.coin_fetch, &p);
    let mut filter = alloy::rpc::types::Filter::new().address(c.coin_fetch).event_signature(CoinFetch::BuyParked::SIGNATURE_HASH);
    if !others {
        filter = filter.topic2(own.iter().map(|a| a.into_word()).collect::<Vec<_>>());
    }
    let mut seen = BTreeSet::new();
    let mut sent = Vec::new();
    for l in logs(&p, filter, d.block, None).await? {
        let Ok(ev) = CoinFetch::BuyParked::decode_log(&l.inner) else { continue };
        if !completes_for(ev.payer, &own, others) || !seen.insert((ev.coin, ev.payer)) {
            continue;
        }
        if f.parked(ev.coin, ev.payer).call().await.map_err(|e| e.to_string())?.is_zero() {
            continue;
        }
        let call = f.completeBuy(ev.coin, ev.payer);
        // Still can't buy (a pushed price, a coin younger than the fetch's window): it waits for the next pass. Its swap
        // is held to UNB's pool's mean and the coin's own, so the one that refused it is sampled for the passes after.
        if call.call().await.is_err() {
            let _ = super::sample_pool_if_held(chain, keys).await;
            if let Err(e) = sample_coin_if_held(&p, &d, ev.coin).await {
                eprintln!("coins: {e}");
            }
            continue;
        }
        let call = match super::gas::swap_limit(&call).await { Some(g) => call.gas(g), None => call };
        let tx = send!(call, "completing a parked coin buy");
        log("Completed a parked coin buy", "coin", None, &tx, Some(format!("the coins a fetch paid for, now staked for {:#x}", ev.payer)));
        sent.push(tx);
    }
    Ok(sent)
}

/// Sends on route shares Settlement held for the owner's own payers because their call into the fetch failed inside a
/// claim (`LeanSettlement.sendHeld`). Tried first as a call: one that still fails waits.
pub async fn send_own_held(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<Vec<String>, String> {
    let d = chain.deployed()?;
    if coins_of(&d).is_err() {
        return Ok(Vec::new());
    }
    let own = own_payers(keys)?;
    let p = as_signer(owner_signer(keys)?).await?;
    let s = LeanSettlement::new(d.settlement, &p);
    let filter = alloy::rpc::types::Filter::new()
        .address(d.settlement)
        .event_signature(LeanSettlement::LegFailed::SIGNATURE_HASH)
        .topic1(B256::from(U256::from(1u8)))
        .topic3(own.iter().map(|a| a.into_word()).collect::<Vec<_>>());
    let mut seen = BTreeSet::new();
    let mut sent = Vec::new();
    for l in logs(&p, filter, d.block, None).await? {
        let Ok(ev) = LeanSettlement::LegFailed::decode_log(&l.inner) else { continue };
        if !seen.insert((ev.entryId, ev.payer)) {
            continue;
        }
        let k = keccak256((ev.entryId, ev.payer).abi_encode());
        if s.routeHeld(k).call().await.map_err(|e| e.to_string())?.is_zero() {
            continue;
        }
        let call = s.sendHeld(ev.entryId, ev.payer);
        if call.call().await.is_err() {
            continue;
        }
        let call = match super::gas::swap_limit(&call).await { Some(g) => call.gas(g), None => call };
        let tx = send!(call, "sending on a held route share");
        log("Sent on a held route share", "coin", None, &tx, Some(format!("entry {:#x}: its fetch now buys the coin it couldn't in the claim", ev.entryId)));
        sent.push(tx);
    }
    Ok(sent)
}

/// What the node knows of a coin whose parked buy was just refused, before it pays to sample the coin's price
/// (`samples_coin`).
#[derive(Clone, Copy, Debug)]
pub struct CoinSampling {
    /// The chain's clock, and when the coin last traded (`RouteCoins.lastTradeAt`).
    pub now: u64,
    pub last_trade: u64,
    /// When this node last sampled the coin, if it has since it started.
    pub last_sample: Option<u64>,
    /// The coin's time-weighted price is what holds the buy back: it has none yet, or the price now stands further from
    /// it than a fetch buys at (`coin_mean_holds`).
    pub mean_holds: bool,
}

/// Whether this pass samples a coin's price (`CoinFetch.poke`): only for a buy (parked, or a bounty's) the coin's mean refused, and only
/// where the contract does anything with the sample. A coin nobody traded for `FETCH_WINDOW` is read at its price now
/// (`CoinFetch.referenceOf`), so its sample changes nothing; and the contract keeps one sample a window, so another
/// inside it changes nothing either. Every claim and every completed buy samples its own coin. Never on an idle pass, as
/// for UNB's pool (`samples_pool`, UNB-355).
pub fn samples_coin(s: CoinSampling) -> bool {
    s.mean_holds && s.now.saturating_sub(s.last_trade) < FETCH_WINDOW && s.last_sample.is_none_or(|at| s.now.saturating_sub(at) >= FETCH_WINDOW)
}

/// Whether a coin's time-weighted price refuses a fetch's buy at `spot` (`CoinFetch._within`): no mean yet, or `spot`
/// more than `FETCH_MAX_DRIFT_BPS` from it either way.
pub fn coin_mean_holds(mean: U256, spot: U256) -> bool {
    let bps = |n: u64| U256::from(n);
    mean.is_zero() || spot * bps(10_000) > mean * bps(10_000 + FETCH_MAX_DRIFT_BPS) || spot * bps(10_000) < mean * bps(10_000 - FETCH_MAX_DRIFT_BPS)
}

/// When this node last sampled each coin, by the chain's clock.
static COIN_SAMPLES: LazyLock<std::sync::Mutex<HashMap<Address, u64>>> = LazyLock::new(Default::default);

/// Samples `coin`'s price when that is what a refused parked buy, or a bounty's release into the coin, waits on (`samples_coin`): the transaction, if one went.
pub(super) async fn sample_coin_if_held<P>(p: &P, d: &Deployment, coin: Address) -> Result<Option<String>, String>
where
    P: Provider + WalletProvider<Wallet = crate::rpc::NodeWallet> + Clone,
{
    let c = coins_of(d)?;
    let f = CoinFetch::new(c.coin_fetch, p);
    let last_trade = RouteCoins::new(c.route_coins, p).lastTradeAt(coin).call().await.map_err(|e| e.to_string())?;
    let r = f.referenceOf(coin).call().await.map_err(|e| e.to_string())?;
    let now = p.get_block_by_number(alloy::eips::BlockNumberOrTag::Latest).await.map_err(|e| e.to_string())?.map(|b| b.header.timestamp).unwrap_or(0);
    let last_sample = COIN_SAMPLES.locked().get(&coin).copied();
    if !samples_coin(CoinSampling { now, last_trade, last_sample, mean_holds: coin_mean_holds(r.mean, r.spot) }) {
        return Ok(None);
    }
    let call = f.poke(coin);
    if call.call().await.is_err() {
        return Ok(None);
    }
    // Kept before it goes: a sample whose receipt is late isn't sent again inside the window.
    COIN_SAMPLES.locked().insert(coin, now);
    let tx = send!(call, "sampling a route coin's price");
    log("Sampled a route coin's price", "coin", None, &tx, Some(format!("{coin:#x}, so a buy a fetch parked can go through")));
    Ok(Some(tx))
}

/// One launch the listing's first buy made (`coin_dev_buy_bps`), as the owner is shown it on Money (`first_buys`).
/// Kept in `<chain>/coin-first-buys.json` from before the launch is sent, so a launch the node lost sight of is
/// recognised when it lands, and a stake the node didn't get to send after it goes out on a later pass.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct FirstBuy {
    pub entry: String,
    pub coin: String,
    /// The site (domain) and description of the route whose coin was launched, when known locally.
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub what: Option<String>,
    /// The share of the wallet's UNB it spent, in basis points, and the UNB that was.
    pub bps: u32,
    pub unb: f64,
    /// The coins it bought, in whole coins and exactly in units, staked for the owner with exit delay `delay` seconds.
    pub coins: f64,
    pub units: String,
    pub delay: u64,
    /// The launch's transaction; none while it may still land.
    pub launch_tx: Option<String>,
    /// The stake's transaction once it went; `none` when the coins had left the wallet before it could.
    pub stake_tx: Option<String>,
    pub at: u64,
}

fn first_buys_path() -> std::path::PathBuf {
    dir().join("coin-first-buys.json")
}

/// The launches the listing's first buy made, oldest first.
pub fn first_buys() -> Vec<FirstBuy> {
    store::read_json(&first_buys_path(), &unbrowse_files::COIN_FIRST_BUYS)
}

fn keep_first_buys(all: &[FirstBuy]) -> Result<(), String> {
    store::write_json(&first_buys_path(), &unbrowse_files::COIN_FIRST_BUYS, &all.to_vec())
}

/// Dust floor in USDC below which an automatic USDC -> UNB swap is skipped so network fees never exceed the stake
/// (`decide.list-launch-and-use-to-own`).
pub const MIN_AUTO_SWAP_USDC: f64 = 0.05;

/// Inputs that size an automatic route-coin buy/launch (`plan_auto_stake`): wallet UNB, wallet USDC, the gas reserve
/// kept in USDC, the pool's steady quote for one whole USDC (`steadyQuoteUnbOut(1 USDC)`), the dust floor, and the
/// owner's share in basis points (`coin_dev_buy_bps` or `coin_feedback_stake_bps`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoStakeInputs {
    pub held_unb: U256,
    pub wallet_usdc: U256,
    pub gas_reserve_usdc: U256,
    pub unb_per_usdc: U256,
    pub one_usdc: U256,
    pub min_swap_usdc: U256,
    pub bps: u32,
}

/// Output of `plan_auto_stake`: how much USDC to swap into UNB first (0 when UNB already covers the target or the
/// missing swap is below `min_swap_usdc`), and how much UNB to spend on the launch or buy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoStakePlan {
    pub swap_usdc: U256,
    pub spend_unb: U256,
}

/// Sizes an automatic stake (`coin.dev-buy` or `coin.use-to-own`) against spendable wallet balance (wallet UNB plus
/// wallet USDC above `gas_reserve_usdc`), swapping only the missing USDC -> UNB when it clears `min_swap_usdc`.
/// Matches `spec/app/coin_auto_stake.qnt` (`plan_auto_stake`).
pub fn plan_auto_stake(i: AutoStakeInputs) -> AutoStakePlan {
    let bps = i.bps.min(10_000);
    if bps == 0 {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO };
    }
    let spendable_usdc = i.wallet_usdc.saturating_sub(i.gas_reserve_usdc);
    let usdc_in_unb = if !i.unb_per_usdc.is_zero() && !i.one_usdc.is_zero() {
        spendable_usdc.saturating_mul(i.unb_per_usdc) / i.one_usdc
    } else {
        U256::ZERO
    };
    let total_unb = i.held_unb.saturating_add(usdc_in_unb);
    let target = first_buy_units(total_unb, bps);
    if target.is_zero() {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO };
    }
    if i.held_unb >= target {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: target };
    }
    if i.unb_per_usdc.is_zero() || i.one_usdc.is_zero() {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: i.held_unb };
    }
    let shortfall = target - i.held_unb;
    let need = (shortfall.saturating_mul(i.one_usdc).saturating_add(i.unb_per_usdc - U256::from(1u64)) / i.unb_per_usdc).min(spendable_usdc);
    if need < i.min_swap_usdc {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: i.held_unb };
    }
    AutoStakePlan { swap_usdc: need, spend_unb: target }
}

/// Caps `plan_auto_stake(i)` so an agent-triggered feedback stake never spends more than `max_usdc` of the agent's
/// remaining daily spending cap. Fails closed (returns zero) when `max_usdc` is zero or the pool cannot price UNB.
pub fn cap_auto_stake(i: AutoStakeInputs, max_usdc: U256) -> AutoStakePlan {
    if max_usdc.is_zero() || i.unb_per_usdc.is_zero() || i.one_usdc.is_zero() {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO };
    }
    let plan = plan_auto_stake(i);
    let max_unb = max_usdc.saturating_mul(i.unb_per_usdc) / i.one_usdc;
    let target = plan.spend_unb.min(max_unb);
    if target.is_zero() {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO };
    }
    if i.held_unb >= target {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: target };
    }
    let spendable_usdc = i.wallet_usdc.saturating_sub(i.gas_reserve_usdc);
    let shortfall = target - i.held_unb;
    let need = (shortfall.saturating_mul(i.one_usdc).saturating_add(i.unb_per_usdc - U256::from(1u64)) / i.unb_per_usdc).min(spendable_usdc).min(max_usdc);
    if need < i.min_swap_usdc {
        return AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: i.held_unb.min(target) };
    }
    AutoStakePlan { swap_usdc: need, spend_unb: target }
}

static SWAP_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Swaps exact `usdc_in` USDC from the owner's wallet into UNB through the deployment's verified UNB/USDC pool
/// (`UnbPool` / `V4UnbPool`), while the caller holds `SWAP_LOCK`, guarded by `steadyQuoteUnbOut`, `TRADE_SLIPPAGE_BPS`,
/// `inflight`, and an exact allowance taken back after (`decide.list-launch-and-use-to-own`). Returns `Ok(true)` once
/// a swap transaction has landed (reconciling `pending_swap_restore` before clearing `inflight`), or `Ok(false)` when
/// no swap was broadcast (zero amount, missing pool, or unavailable quote).
async fn swap_usdc_for_unb(
    chain: &Chain,
    keys: &(dyn KeyStore + Sync),
    usdc_in: U256,
    tag: &str,
    feedback_ctx: Option<(FeedbackKey, B256, u64)>,
    _swap: &tokio::sync::MutexGuard<'_, ()>,
) -> Result<bool, String> {
    let d = chain.deployed()?;
    if d.pool == Address::ZERO || usdc_in.is_zero() {
        return Ok(false);
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let me = p.default_signer_address();
    let pool = UnbPool::new(d.pool, &p);
    let quoted = pool.steadyQuoteUnbOut(usdc_in).call().await.unwrap_or(U256::ZERO);
    if quoted.is_zero() {
        return Ok(false);
    }
    let key = format!("swap-{tag}");
    clear_to_send(&p, &key).await?;
    crate::rpc::once_allowed()?;
    let before = UNB::new(d.unb, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?;
    approve(&p, &d, d.pool, d.usdc, me, usdc_in).await?;
    let call = pool.swapUsdcForUnb(usdc_in, at_least(quoted).max(U256::from(1u64)), me);
    let watch = (d.unb, UNB::new(d.unb, &p).balanceOf(me).calldata().clone());
    let usdc_f = d.usdc_f(usdc_in);
    let sent: Result<_, String> = async { Ok(crate::rpc::once!(call, &key, usdc_f, None, watch, "swapping USDC for UNB")) }.await;
    allowance_after(&p, &sent, d.pool, d.usdc, me, "the USDC swap it was for may still land").await?;
    let receipt = sent?;
    // Reconcile `pending_swap_restore` BEFORE `inflight::done` so a crash or post-swap RPC failure never lets
    // recovery mistake a confirmed swap for a reverted one.
    if let Some((fb_key, fb_entry, fb_delay)) = feedback_ctx {
        if receipt.status() {
            clear_pending_swap_restore(fb_key, fb_entry, fb_delay)?;
        } else {
            restore_pending_feedback_swap(fb_key, fb_entry, fb_delay)?;
        }
    }
    inflight::done(&key)?;
    if !receipt.status() {
        return Err("swapping USDC for UNB was reverted".into());
    }
    let after = UNB::new(d.unb, &p).balanceOf(me).call().await.unwrap_or(before);
    let got = after.saturating_sub(before);
    log("Swapped USDC for UNB", "coin", Some(unb_f(got)), &tx_hash(&receipt), Some(format!("converted ${:.2} USDC into {:.4} UNB for automatic staking", usdc_f, unb_f(got))));
    Ok(true)
}

/// Reads the live inputs that size an automatic route-coin stake (`coin.dev-buy` or `coin.use-to-own`):
/// wallet UNB, wallet USDC (excluding `paid_out_here`), gas reserve, pool quote for 1 USDC, and dust floor.
pub(crate) async fn auto_stake_inputs(chain: &Chain, keys: &(dyn KeyStore + Sync), bps: u32) -> Result<AutoStakeInputs, String> {
    let d = chain.deployed()?;
    let p = ProviderBuilder::new().connect_http(url());
    let me = owner_signer(keys)?.address();
    let held_unb = UNB::new(d.unb, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?;
    let paid_out = super::wallet::paid_out_here()?;
    let wallet_usdc = USDC::new(d.usdc, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?.saturating_sub(paid_out);
    let gas_reserve_usdc = d.usdc_units(super::wallet::gas_keep(chain, &p, &d).await?);
    let one_usdc = d.usdc_units(1.0);
    let unb_per_usdc = if d.pool != Address::ZERO { UnbPool::new(d.pool, &p).steadyQuoteUnbOut(one_usdc).call().await.unwrap_or(U256::ZERO) } else { U256::ZERO };
    Ok(AutoStakeInputs {
        held_unb,
        wallet_usdc,
        gas_reserve_usdc,
        unb_per_usdc,
        one_usdc,
        min_swap_usdc: d.usdc_units(MIN_AUTO_SWAP_USDC),
        bps,
    })
}

/// Prepared `coin.dev-buy` launch bounded by any opt-in daily listing budget (`decide.listing-budget-opt-in`).
struct PreparedDevBuy {
    units: U256,
    principal_micros: u64,
    swapped_micros: u64,
    swap_gas_wei: U256,
    launch_gas_cap_wei: U256,
    hold: crate::listing_budget::ListingHold,
}

/// Plans, reserves against `listing-spend.json`, and swaps missing USDC -> UNB for a listing's `coin.dev-buy`,
/// respecting `Settings::listing_budget_usdc_per_day` (`None` = unlimited by default). Returns `Ok(None)` cleanly
/// when the wallet has `$0` / below dust floor or today's opt-in daily listing budget is spent.
async fn prepare_dev_buy_unb(
    chain: &Chain,
    keys: &(dyn KeyStore + Sync),
    bps: u32,
    budget: Option<f64>,
    tag: &str,
    swap: &tokio::sync::MutexGuard<'_, ()>,
) -> Result<Option<PreparedDevBuy>, String> {
    let d = chain.deployed()?;
    let spent = crate::listing_budget::spent_today()?;
    let inputs = auto_stake_inputs(chain, keys, bps).await?;
    let gas_headroom = crate::listing_budget::estimate_dev_buy_gas_micros().await;
    let (plan, est_charge_micros) = crate::listing_budget::plan_dev_buy(inputs, budget, spent.spent_micros, gas_headroom);
    if plan.spend_unb.is_zero() {
        return Ok(None);
    }
    let hold = crate::listing_budget::ListingHold::reserve(est_charge_micros, budget)?;
    let total_gas_cap = if live().is_some() && budget.is_some() {
        crate::listing_budget::micros_to_gas_wei(gas_headroom)
    } else {
        U256::MAX
    };
    let mut swapped_micros = 0u64;
    let mut swap_gas_wei = U256::ZERO;
    if !plan.swap_usdc.is_zero() {
        let swap_usdc_f = d.usdc_f(plan.swap_usdc);
        let (swapped, gas_used) = crate::rpc::within_budget(total_gas_cap, swap_usdc_for_unb(chain, keys, plan.swap_usdc, tag, None, swap)).await;
        swap_gas_wei = gas_used;
        match swapped {
            Ok(true) => swapped_micros = crate::listing_budget::cost_to_micros(swap_usdc_f),
            Ok(false) => {}
            Err(e) => {
                if crate::rpc::unsettled(&e) {
                    hold.keep_reserved();
                } else {
                    let gas_m = if live().is_some() { crate::listing_budget::gas_wei_to_micros(swap_gas_wei) } else { 0 };
                    hold.commit_actual(gas_m);
                }
                return Err(e);
            }
        }
    }
    let p = ProviderBuilder::new().connect_http(url());
    let me = match owner_signer(keys) {
        Ok(s) => s.address(),
        Err(e) => {
            let gas_m = if live().is_some() { crate::listing_budget::gas_wei_to_micros(swap_gas_wei) } else { 0 };
            hold.commit_actual(swapped_micros.saturating_add(gas_m));
            return Err(e);
        }
    };
    let held_now = match UNB::new(d.unb, &p).balanceOf(me).call().await {
        Ok(b) => b,
        Err(e) => {
            let gas_m = if live().is_some() { crate::listing_budget::gas_wei_to_micros(swap_gas_wei) } else { 0 };
            hold.commit_actual(swapped_micros.saturating_add(gas_m));
            return Err(e.to_string());
        }
    };
    let units = plan.spend_unb.min(held_now);
    if units.is_zero() {
        let gas_m = if live().is_some() { crate::listing_budget::gas_wei_to_micros(swap_gas_wei) } else { 0 };
        hold.commit_actual(swapped_micros.saturating_add(gas_m));
        return Ok(None);
    }
    let principal_micros = crate::listing_budget::unb_to_usdc_micros_ceil(units, inputs.unb_per_usdc).unwrap_or(0).max(swapped_micros);
    let launch_gas_cap_wei = if total_gas_cap == U256::MAX { U256::MAX } else { total_gas_cap.saturating_sub(swap_gas_wei) };
    Ok(Some(PreparedDevBuy { units, principal_micros, swapped_micros, swap_gas_wei, launch_gas_cap_wei, hold }))
}

/// Reads wallet UNB + USDC above the gas reserve (excluding funds the owner already withdrew to this address,
/// `paid_out_here`), plans the stake via `plan_auto_stake` (or `cap_auto_stake` when `agent_cap` bounds an
/// agent-triggered feedback stake, reserving the estimated USDC under `claims::reserve_feedback_cap` BEFORE swapping),
/// swaps only the missing USDC -> UNB when needed, and returns `(unb_units_to_spend, usdc_value_spent, cap_reservation)`.
/// Callers hold `SWAP_LOCK` across planning, swapping, and spending the UNB (`launch_units` / `buy_units`) so
/// concurrent auto-stakes on different coins cannot double-count the same USDC, UNB, or agent daily cap.
async fn prepare_auto_stake_unb(
    chain: &Chain,
    keys: &(dyn KeyStore + Sync),
    bps: u32,
    agent_cap: Option<(u32, u64, f64, f64)>,
    feedback_ctx: Option<(FeedbackKey, B256, u64)>,
    tag: &str,
    swap: &tokio::sync::MutexGuard<'_, ()>,
) -> Result<(U256, f64, f64, Option<super::claims::FeedbackCapReserved>), String> {
    let d = chain.deployed()?;
    let p = ProviderBuilder::new().connect_http(url());
    let me = owner_signer(keys)?.address();
    let inputs = auto_stake_inputs(chain, keys, bps).await?;
    let one_usdc = inputs.one_usdc;
    let unb_per_usdc = inputs.unb_per_usdc;
    let (plan, mut cap_hold) = match agent_cap {
        Some((idx, epoch, on_chain_spent, cap)) => {
            let remaining = super::claims::remaining_cap_for_agent(idx, epoch, on_chain_spent, cap)?;
            if !(remaining > 0.0) {
                return Ok((U256::ZERO, 0.0, 0.0, None));
            }
            let plan = cap_auto_stake(inputs, d.usdc_units(remaining));
            if plan.spend_unb.is_zero() {
                return Ok((U256::ZERO, 0.0, 0.0, None));
            }
            let est_usdc = d.usdc_f(plan.spend_unb.saturating_mul(one_usdc).saturating_add(unb_per_usdc - U256::from(1u64)) / unb_per_usdc);
            let hold = super::claims::reserve_feedback_cap(idx, epoch, est_usdc, on_chain_spent, cap)?;
            (plan, Some(hold))
        }
        None => (plan_auto_stake(inputs), None),
    };
    if plan.spend_unb.is_zero() {
        return Ok((U256::ZERO, 0.0, 0.0, None));
    }
    let prior_same = match (feedback_ctx, agent_cap) {
        (Some((fb_key, _, _)), Some((idx, epoch, _, _))) => feedback_record_spend(fb_key, idx, epoch)?,
        _ => 0.0,
    };
    let mut swapped_usdc = 0.0;
    if !plan.swap_usdc.is_zero() {
        let swap_usdc_f = d.usdc_f(plan.swap_usdc);
        let swap_unb_target = (!unb_per_usdc.is_zero())
            .then(|| plan.spend_unb.min(plan.swap_usdc.saturating_mul(unb_per_usdc) / one_usdc))
            .filter(|u| !u.is_zero());
        // Atomically shift the swap's USDC spend from `cap_hold` (in-memory) to `COIN_FEEDBACK_BUYS` (on-disk)
        // BEFORE broadcast so a timed-out swap stays counted without double-counting against concurrent fetches,
        // carries `pending_swap_restore` for reverted swaps, and carries `resume_unb` so a late-landing swap finishes
        // buying and staking automatically in `stake_feedback_buys`.
        if let Some((fb_key, fb_entry, fb_delay)) = feedback_ctx {
            match (agent_cap, cap_hold.as_mut()) {
                (Some((idx, epoch, _, _)), Some(hold)) => {
                    let rec = FeedbackAgentSpend { agent: idx, epoch, spent_usdc: prior_same + swap_usdc_f };
                    let restore = FeedbackRestore { agent: idx, epoch, restore_usdc: prior_same };
                    hold.commit_to_disk(swap_usdc_f, || note_feedback_swap_started(fb_key, fb_entry, fb_delay, Some(rec), Some(restore), swap_unb_target))?;
                }
                _ => note_feedback_swap_started(fb_key, fb_entry, fb_delay, None, None, swap_unb_target)?,
            }
        }
        match swap_usdc_for_unb(chain, keys, plan.swap_usdc, tag, feedback_ctx, swap).await {
            Ok(true) => {
                swapped_usdc = swap_usdc_f;
            }
            Ok(false) => {
                // Quote unavailable or zero: no swap was broadcast, so restore the pre-swap charge cleanly.
                if let Some((fb_key, fb_entry, fb_delay)) = feedback_ctx {
                    let who = agent_cap.map(|(idx, epoch, _, _)| (idx, epoch));
                    let _ = restore_feedback_attempt(fb_key, fb_entry, fb_delay, who, prior_same);
                }
            }
            Err(e) => {
                if let Some((fb_key, fb_entry, fb_delay)) = feedback_ctx {
                    let swap_key = format!("swap-{tag}");
                    if !crate::rpc::unsettled(&e) && matches!(inflight::settle(&p, &swap_key).await, Ok(Settled::Clear)) {
                        let _ = restore_pending_feedback_swap(fb_key, fb_entry, fb_delay);
                    }
                }
                return Err(e);
            }
        }
    }
    let held_now = UNB::new(d.unb, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?;
    let spend = plan.spend_unb.min(held_now);
    let spent_usdc = if !unb_per_usdc.is_zero() && !spend.is_zero() {
        d.usdc_f(spend.saturating_mul(one_usdc).saturating_add(unb_per_usdc - U256::from(1u64)) / unb_per_usdc)
    } else {
        0.0
    };
    let committed_swap_usdc = prior_same + swapped_usdc;
    let total_usdc = feedback_attempt_total(prior_same, swapped_usdc, spent_usdc);
    Ok((spend, total_usdc, committed_swap_usdc, cap_hold))
}

/// Conservative total USDC charged to `(agent, epoch)` for a feedback-stake attempt: any prior landed spend on this
/// route coin (`prior_same`) PLUS this attempt's spend (`max(swapped_usdc, spent_usdc)`), so a retry buying with other
/// UNB after an earlier landed swap never undercounts against the agent's daily cap.
fn feedback_attempt_total(prior_same: f64, swapped_usdc: f64, spent_usdc: f64) -> f64 {
    prior_same + swapped_usdc.max(spent_usdc)
}

/// The listing's first buy for a wallet holding `held` UNB: `bps` basis points of it, rounded down.
pub fn first_buy_units(held: U256, bps: u32) -> U256 {
    held * U256::from(bps.min(10_000)) / U256::from(10_000u64)
}

static LAUNCH_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// The listing's first buy (`coin_dev_buy_bps`, 1% of the wallet's UNB by default, `decide.dev-buy-default-on`): each
/// entry the owner's wallet is credited with that has no coin is launched with that share of the UNB the wallet holds
/// at that moment, and the coins it bought are staked for the owner at its fetch delay (`CoinStakes.fetchDelayOf`),
/// each through `inflight` and an exact allowance to the verified contract. The owner is told of each in the activity
/// feed and on Money (`first_buys`). A wallet with no UNB, or a share too small for the curve to sell anything for,
/// launches nothing, and the route stays listed. Never twice: an entry with a coin is passed by, a launch or stake
/// that may still land is not sent again, and one the node lost sight of is taken up once it lands.
static PENDING_LAUNCH_FOR_FUNDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether at least one live own listing is waiting on wallet funds/UNB to launch or stake its route coin
/// (`decide.delist-on-failure-and-backfill-listing`).
pub fn waiting_for_funds() -> bool {
    PENDING_LAUNCH_FOR_FUNDS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Arms `PENDING_LAUNCH_FOR_FUNDS` when swap/approval preparation during `launch_listed` stops for insufficient native
/// gas so external gas funding wakes coin launch promptly instead of waiting for the 60s background pass.
fn arm_launch_pending_on_gas_error(err: &str) {
    if super::stopped_for_gas(err) {
        PENDING_LAUNCH_FOR_FUNDS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub async fn launch_listed(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<Vec<String>, String> {
    let _launch = LAUNCH_LOCK.lock().await;
    // Retry any rooted listings whose initial `Listings.show` failed transiently before scanning credited entries.
    crate::listing::show_pending_on_chain(chain, keys).await;
    let mut pending_funds = false;
    let d = chain.deployed()?;
    let Ok(c) = coins_of(&d) else { return Ok(Vec::new()) };
    let p = ProviderBuilder::new().connect_http(url());
    let me = owner_signer(keys)?.address();
    let rc = RouteCoins::new(c.route_coins, &p);
    let mut sent = Vec::new();
    // First buys sent before: one whose launch the node lost sight of, and stakes still to send.
    let mut all = first_buys();
    let mut changed = false;
    for b in all.iter_mut().filter(|b| b.launch_tx.is_none()) {
        let Ok(entry) = b.entry.parse::<B256>() else { continue };
        let key = coin_key("launch", entry);
        match inflight::settle(&p, &key).await? {
            Settled::Waiting(_) => {}
            Settled::Landed(_, r) => {
                inflight::done(&key)?;
                let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
                let (_, coins) = bought_in(&r, coin, me).unwrap_or_default();
                (b.coins, b.units, b.launch_tx) = (unb_f(coins), coins.to_string(), Some(tx_hash(&r)));
                changed = true;
            }
            // Nothing kept: it never went, or it landed and the node stopped before writing it down. The chain says which:
            // this wallet's launch of the entry's coin, if there is one, is this first buy.
            Settled::Clear => {
                let filter = alloy::rpc::types::Filter::new().address(c.route_coins).event_signature(RouteCoins::Launched::SIGNATURE_HASH).topic1(entry).topic3(me.into_word());
                let launched = match logs(&p, filter, d.block, None).await?.first().and_then(|l| l.transaction_hash) {
                    Some(tx) => p.get_transaction_receipt(tx).await.map_err(|e| e.to_string())?,
                    None => None,
                };
                let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
                match launched.as_ref().and_then(|r| bought_in(r, coin, me).map(|(_, coins)| (coins, tx_hash(r)))) {
                    Some((coins, tx)) => (b.coins, b.units, b.launch_tx) = (unb_f(coins), coins.to_string(), Some(tx)),
                    None => b.launch_tx = Some(String::new()),
                }
                changed = true;
            }
        }
    }
    all.retain(|b| b.launch_tx.as_deref() != Some(""));
    if changed {
        keep_first_buys(&all)?;
    }
    sent.extend(stake_first_buys(chain, keys).await);
    sent.extend(stake_feedback_buys(chain, keys).await);

    let settings = store::load_settings();
    let bps = settings.coin_dev_buy_bps;
    if bps == 0 {
        let unstaked = first_buys().iter().any(|b| b.launch_tx.as_deref().is_some_and(|t| !t.is_empty()) && b.stake_tx.is_none());
        PENDING_LAUNCH_FOR_FUNDS.store(unstaked, std::sync::atomic::Ordering::Relaxed);
        return Ok(sent);
    }
    let listing_budget = settings.listing_budget();
    let delay = fetch_delay(chain, keys).await?.max(1);
    let settlement = LeanSettlement::new(d.settlement, &p);
    for (entry, contributor, _) in super::discovery::credited(&p, &d, d.block, None).await? {
        if contributor != me || rc.coinOf(entry).call().await.map_err(|e| e.to_string())? != Address::ZERO {
            continue;
        }
        if first_buys().iter().any(|b| b.entry == format!("{entry:#x}") && b.launch_tx.is_none()) {
            continue;
        }
        // Serialize against `delist_route` (`BOOK`) and other swaps (`SWAP_LOCK`) before checking liveness and swapping
        // USDC -> UNB, so a concurrent delist can never trigger an orphaned swap (lock order: LAUNCH_LOCK -> BOOK -> SWAP_LOCK).
        let _book = crate::listing::lock_book().await;
        let _swap = SWAP_LOCK.lock().await;
        if rc.coinOf(entry).call().await.map_err(|e| e.to_string())? != Address::ZERO {
            continue;
        }
        let on_chain = settlement.entry(entry).call().await.map_err(|e| e.to_string())?;
        if on_chain.contributor != me || !on_chain.live {
            continue;
        }
        let prepared = match prepare_dev_buy_unb(chain, keys, bps, listing_budget, &format!("dev-buy-{entry:#x}"), &_swap).await {
            Ok(Some(p)) => p,
            Ok(None) => {
                if crate::listing_budget::upfront_listing_allowed_by_settings() {
                    pending_funds = true;
                }
                continue;
            }
            Err(e) if crate::listing_budget::stopped_for_budget(&e) => continue,
            Err(e) => {
                arm_launch_pending_on_gas_error(&e);
                return Err(e);
            }
        };
        let PreparedDevBuy { units, principal_micros, swapped_micros, swap_gas_wei, launch_gas_cap_wei, hold } = prepared;
        let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
        let label = route_labels(&d).remove(&entry);
        let mut record = FirstBuy {
            entry: format!("{entry:#x}"),
            coin: format!("{coin:#x}"),
            site: label.as_ref().map(|l| l.site.clone()),
            what: label.as_ref().map(|l| l.what.clone()),
            bps,
            unb: unb_f(units),
            coins: 0.0,
            units: "0".into(),
            delay,
            launch_tx: None,
            stake_tx: None,
            at: store::now(),
        };
        let mut kept = first_buys();
        kept.push(record.clone());
        if let Err(e) = keep_first_buys(&kept) {
            let gas_m = if live().is_some() { crate::listing_budget::gas_wei_to_micros(swap_gas_wei) } else { 0 };
            hold.commit_actual(swapped_micros.saturating_add(gas_m));
            return Err(e);
        }
        let described = label.as_ref().map(|l| format!("{} ({}, entry {entry:#x})", l.what, l.site)).unwrap_or_else(|| format!("entry {entry:#x}"));
        let told = format!(
            "Your listing's first buy: {}% of your spendable wallet balance ({} UNB) launched {described}'s coin, and the coins it bought are staked for you with a {delay} s exit delay (`unbrowse-node coin dev-buy` sets the share; 0 turns it off)",
            f64::from(bps) / 100.0,
            unb_f(units)
        );
        let (result, launch_gas_wei) = crate::rpc::within_budget(launch_gas_cap_wei, launch_units(chain, keys, entry, units, Some(told))).await;
        let total_gas_micros = if live().is_some() {
            crate::listing_budget::gas_wei_to_micros(swap_gas_wei.saturating_add(launch_gas_wei))
        } else {
            0
        };
        drop(_swap);
        drop(_book);
        let mut kept = first_buys();
        let at = kept.iter().position(|b| b.entry == record.entry && b.launch_tx.is_none());
        match result {
            Ok((done, coins)) => {
                hold.commit_actual(principal_micros.saturating_add(total_gas_micros));
                (record.coins, record.units, record.launch_tx) = (unb_f(coins), coins.to_string(), Some(done.tx.clone()));
                if let Some(i) = at {
                    kept[i] = record;
                }
                keep_first_buys(&kept)?;
                sent.push(done.tx);
            }
            // Kept: it may still land, and a later pass takes it up.
            Err(e) if crate::rpc::unsettled(&e) => {
                hold.keep_reserved();
                eprintln!("coins: the first buy of entry {entry:#x} may still land: {e}");
            }
            Err(e) => {
                hold.commit_actual(swapped_micros.saturating_add(total_gas_micros));
                if let Some(i) = at {
                    kept.remove(i);
                    keep_first_buys(&kept)?;
                }
                // Too little UNB for the curve to sell anything for (or wallet out of gas): wait for funds.
                if e == SELLS_NOTHING {
                    pending_funds = true;
                } else {
                    if super::stopped_for_gas(&e) {
                        pending_funds = true;
                    }
                    eprintln!("coins: launching entry {entry:#x}'s coin with the listing's first buy: {e}");
                }
            }
        }
    }
    sent.extend(stake_first_buys(chain, keys).await);
    if first_buys().iter().any(|b| b.launch_tx.as_deref().is_some_and(|t| !t.is_empty()) && b.stake_tx.is_none()) {
        pending_funds = true;
    }
    PENDING_LAUNCH_FOR_FUNDS.store(pending_funds, std::sync::atomic::Ordering::Relaxed);
    Ok(sent)
}

/// Stakes each first buy's coins that aren't staked yet, as many of them as the wallet still holds.
async fn stake_first_buys(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Vec<String> {
    let mut sent = Vec::new();
    for b in first_buys().into_iter().filter(|b| b.launch_tx.as_deref().is_some_and(|t| !t.is_empty()) && b.stake_tx.is_none()) {
        let (Ok(entry), Ok(coin), Ok(units)) = (b.entry.parse::<B256>(), b.coin.parse::<Address>(), b.units.parse::<U256>()) else { continue };
        let staked = async {
            let p = ProviderBuilder::new().connect_http(url());
            let me = owner_signer(keys)?.address();
            let held = RouteCoin::new(coin, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?;
            let units = units.min(held);
            if units.is_zero() {
                return Ok("none".to_string());
            }
            stake_units(chain, keys, entry, units, b.delay).await.map(|done| done.tx)
        }
        .await;
        match staked {
            Ok(tx) => {
                let mut kept = first_buys();
                if let Some(x) = kept.iter_mut().find(|x| x.entry == b.entry && x.launch_tx == b.launch_tx) {
                    x.stake_tx = Some(tx.clone());
                }
                if let Err(e) = keep_first_buys(&kept) {
                    eprintln!("coins: keeping the first buys: {e}");
                }
                if tx != "none" {
                    sent.push(tx);
                }
            }
            Err(e) => eprintln!("coins: staking the first buy of entry {entry:#x}: {e}"),
        }
    }
    sent
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// A feedback buy recorded on disk before `buy_units` sends (`bought: None`), upgraded to `bought: Some(units)` from
/// the exact `RouteCoins.Bought` receipt once the buy lands (before `inflight::done`), and marked `staked_tx: Some(tx)`
/// once `stake_units` lands or a stake is seen on chain. Persisting it in `<chain>/coin-feedback-buys.json` ensures:
/// - a restart between buy and stake (or a late-landing timed-out buy across a restart) stakes those exact bought coins
///   instead of buying a second batch or mistaking an independent transfer for a buy;
/// - unstaking and restarting never re-triggers feedback staking for the same route;
/// - per-agent daily feedback spend (`agent`, `epoch`, `spent_usdc`) is counted against the agent's daily cap even
///   across restarts;
/// - any persistence failure fails closed before `buy_units` sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedbackBuyRecord {
    pub coin_stakes: String,
    pub coin: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wallet: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub delay: u64,
    pub before: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bought: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staked_tx: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub spent_usdc: f64,
    /// Per-`(agent, epoch)` USDC charges preserved across retries so a second agent's attempt on the same route coin
    /// never erases an earlier agent's landed swap charge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub charges: Vec<FeedbackCharge>,
    /// Pre-broadcast buy-only cap reservation that must be restored back to `restore_usdc` (preserving any landed swap
    /// charge) if the `"feedback-buy"` transaction times out and later settles as reverted/cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_restore: Option<FeedbackRestore>,
    /// Pre-broadcast swap cap reservation that must be restored back to `restore_usdc` if `"swap-feedback-<entry>"`
    /// times out and later settles as reverted/cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_swap_restore: Option<FeedbackRestore>,
    /// UNB units from a landed feedback swap waiting to finish buying and staking automatically if the original
    /// request exited after a swap timeout (`stake_feedback_buys`). Cleared once `buy_units` lands or the swap reverts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_unb: Option<String>,
    /// True while `"swap-feedback-<entry>"` is in flight and waiting for `settle_feedback_inflight` to confirm or revert.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_swap: bool,
}

/// One agent's persisted USDC charge on a route coin in an epoch (`FeedbackBuyRecord::charges`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedbackCharge {
    pub agent: u32,
    pub epoch: u64,
    pub spent_usdc: f64,
}

/// Recovery floor for an in-flight `"feedback-buy"` whose buy-only cap charge should be released if the buy reverts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedbackRestore {
    pub agent: u32,
    pub epoch: u64,
    pub restore_usdc: f64,
}

type FeedbackKey = (Address, Address, Address);

type FeedbackAgentSpend = FeedbackCharge;

fn record_charges(r: &FeedbackBuyRecord) -> Vec<FeedbackCharge> {
    if !r.charges.is_empty() {
        return r.charges.clone();
    }
    match r.agent {
        Some(agent) if r.spent_usdc.is_finite() && r.spent_usdc > 0.0 => vec![FeedbackCharge { agent, epoch: r.epoch, spent_usdc: r.spent_usdc }],
        _ => Vec::new(),
    }
}

fn record_has_any_spend(r: &FeedbackBuyRecord) -> bool {
    record_charges(r).iter().any(|c| c.spent_usdc.is_finite() && c.spent_usdc > 0.0)
}

static FEEDBACK_STAKED: LazyLock<std::sync::Mutex<BTreeSet<FeedbackKey>>> = LazyLock::new(Default::default);
static FEEDBACK_BUY_LOCK: LazyLock<std::sync::Mutex<()>> = LazyLock::new(Default::default);

fn feedback_buys_path() -> std::path::PathBuf {
    dir().join("coin-feedback-buys.json")
}

fn load_feedback_buys() -> Result<Vec<FeedbackBuyRecord>, String> {
    store::read_json_strict(&feedback_buys_path(), &unbrowse_files::COIN_FEEDBACK_BUYS)
}

fn save_feedback_buys(all: &[FeedbackBuyRecord]) -> Result<(), String> {
    store::write_json(&feedback_buys_path(), &unbrowse_files::COIN_FEEDBACK_BUYS, &all.to_vec())
}

fn feedback_key_matches(r: &FeedbackBuyRecord, key: FeedbackKey) -> bool {
    r.coin_stakes.eq_ignore_ascii_case(&format!("{:#x}", key.0))
        && r.coin.eq_ignore_ascii_case(&format!("{:#x}", key.1))
        && r.wallet.eq_ignore_ascii_case(&format!("{:#x}", key.2))
}

/// Total USDC spent on feedback stakes by `agent_index` in `epoch` across all persisted feedback buy records, so
/// feedback staking always stays inside the agent's daily spending cap (`cap_usdc`) across routes and restarts.
pub fn feedback_spent_by_agent(agent_index: u32, epoch: u64) -> Result<f64, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?
        .iter()
        .flat_map(record_charges)
        .filter(|c| c.agent == agent_index && c.epoch == epoch && c.spent_usdc.is_finite() && c.spent_usdc > 0.0)
        .map(|c| c.spent_usdc)
        .sum())
}

fn is_feedback_staked_on_disk(key: FeedbackKey) -> Result<bool, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?.iter().any(|r| feedback_key_matches(r, key) && r.staked_tx.is_some()))
}

/// Returns pending bought coins ONLY when `rec.bought` was recorded from a proven `RouteCoins.Bought` receipt of this
/// wallet's `"feedback-buy"` transaction — never guessing from wallet balance deltas so independent transfers are never staked.
fn pending_feedback_buy(key: FeedbackKey, held: U256) -> Result<Option<U256>, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    let Some(rec) = load_feedback_buys()?.into_iter().find(|r| feedback_key_matches(r, key) && r.staked_tx.is_none()) else {
        return Ok(None);
    };
    let Some(bought) = rec.bought.as_deref().and_then(|s| s.parse::<U256>().ok()) else {
        return Ok(None);
    };
    let usable = bought.min(held);
    Ok((!usable.is_zero()).then_some(usable))
}

fn feedback_record_spend(key: FeedbackKey, agent: u32, epoch: u64) -> Result<f64, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?
        .iter()
        .filter(|r| feedback_key_matches(r, key))
        .flat_map(record_charges)
        .find(|c| c.agent == agent && c.epoch == epoch)
        .map_or(0.0, |c| c.spent_usdc))
}

fn upsert_feedback_buy(
    key: FeedbackKey,
    entry: B256,
    delay: u64,
    bought: Option<U256>,
    staked_tx: Option<String>,
    spend: Option<FeedbackAgentSpend>,
    pending_restore: Option<FeedbackRestore>,
    pending_swap_restore: Option<FeedbackRestore>,
    resume_unb: Option<U256>,
) -> Result<(), String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    let mut all = load_feedback_buys()?;
    let prev = all.iter().find(|r| feedback_key_matches(r, key)).cloned();
    all.retain(|r| !feedback_key_matches(r, key));
    let mut charges = prev.as_ref().map(record_charges).unwrap_or_default();
    if let Some(s) = spend {
        charges.retain(|c| !(c.agent == s.agent && c.epoch == s.epoch));
        if s.spent_usdc.is_finite() && s.spent_usdc > 0.0 {
            charges.push(s);
        }
    }
    let (agent, epoch, spent_usdc) = match charges.last().copied() {
        Some(c) => (Some(c.agent), c.epoch, c.spent_usdc),
        None => (None, 0, 0.0),
    };
    all.push(FeedbackBuyRecord {
        coin_stakes: format!("{:#x}", key.0),
        coin: format!("{:#x}", key.1),
        wallet: format!("{:#x}", key.2),
        entry: format!("{entry:#x}"),
        delay,
        before: "0".into(),
        bought: bought.map(|b| b.to_string()),
        staked_tx,
        agent,
        epoch,
        spent_usdc,
        charges,
        pending_restore,
        pending_swap_restore,
        resume_unb: resume_unb.filter(|u| !u.is_zero()).map(|u| u.to_string()),
        pending_swap: pending_swap_restore.is_some() || resume_unb.is_some_and(|u| !u.is_zero()),
    });
    save_feedback_buys(&all)
}

/// Reverts an unsent or reverted `"feedback-buy"` or `"swap-feedback-*"` attempt for `(agent, epoch)` back to
/// `restore_usdc` without erasing any other agent's recorded charge on the same route coin; deletes the record only
/// when no charges remain.
fn restore_feedback_attempt(key: FeedbackKey, entry: B256, delay: u64, who: Option<(u32, u64)>, restore_usdc: f64) -> Result<(), String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    let mut all = load_feedback_buys()?;
    let prev = all.iter().find(|r| feedback_key_matches(r, key)).cloned();
    all.retain(|r| !feedback_key_matches(r, key));
    let mut charges = prev.as_ref().map(record_charges).unwrap_or_default();
    if let Some((agent, epoch)) = who {
        charges.retain(|c| !(c.agent == agent && c.epoch == epoch));
        if restore_usdc.is_finite() && restore_usdc > 0.0 {
            charges.push(FeedbackCharge { agent, epoch, spent_usdc: restore_usdc });
        }
    }
    if !charges.is_empty() {
        let last = charges[charges.len() - 1];
        all.push(FeedbackBuyRecord {
            coin_stakes: format!("{:#x}", key.0),
            coin: format!("{:#x}", key.1),
            wallet: format!("{:#x}", key.2),
            entry: format!("{entry:#x}"),
            delay,
            before: "0".into(),
            bought: None,
            staked_tx: None,
            agent: Some(last.agent),
            epoch: last.epoch,
            spent_usdc: last.spent_usdc,
            charges,
            pending_restore: None,
            pending_swap_restore: None,
            resume_unb: None,
            pending_swap: false,
        });
    }
    save_feedback_buys(&all)
}

/// Releases any persisted `pending_restore` buy-only charge once `"feedback-buy"` has settled without buying coins.
fn restore_pending_feedback_buy(key: FeedbackKey, entry: B256, delay: u64) -> Result<(), String> {
    let pending = {
        let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
        load_feedback_buys()?
            .into_iter()
            .find(|r| feedback_key_matches(r, key) && r.staked_tx.is_none() && r.bought.is_none())
            .and_then(|r| r.pending_restore)
    };
    if let Some(r) = pending {
        restore_feedback_attempt(key, entry, delay, Some((r.agent, r.epoch)), r.restore_usdc)?;
    }
    Ok(())
}

/// Releases any persisted `pending_swap_restore` swap charge (and `resume_unb`) once `"swap-feedback-<entry>"` settled without swapping.
/// Never erases `resume_unb` for a swap that already confirmed (`!pending_swap && pending_swap_restore.is_none()`).
fn restore_pending_feedback_swap(key: FeedbackKey, entry: B256, delay: u64) -> Result<(), String> {
    let found = {
        let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
        load_feedback_buys()?
            .into_iter()
            .find(|r| feedback_key_matches(r, key) && r.staked_tx.is_none() && r.bought.is_none() && (r.pending_swap || r.pending_swap_restore.is_some()))
            .map(|r| (r.pending_swap_restore, r.pending_swap))
    };
    if let Some((pending, pending_swap)) = found {
        if let Some(r) = pending {
            restore_feedback_attempt(key, entry, delay, Some((r.agent, r.epoch)), r.restore_usdc)?;
        } else if pending_swap {
            restore_feedback_attempt(key, entry, delay, None, 0.0)?;
        }
    }
    Ok(())
}

fn resume_feedback_unb(key: FeedbackKey) -> Result<Option<U256>, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?
        .into_iter()
        .find(|r| feedback_key_matches(r, key) && r.staked_tx.is_none() && r.bought.is_none() && !r.pending_swap)
        .and_then(|r| r.resume_unb.as_deref().and_then(|s| s.parse::<U256>().ok()))
        .filter(|u| !u.is_zero()))
}

fn clear_pending_swap_restore(key: FeedbackKey, entry: B256, delay: u64) -> Result<(), String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    let mut all = load_feedback_buys()?;
    let mut changed = false;
    for r in &mut all {
        if feedback_key_matches(r, key) && (r.pending_swap_restore.is_some() || r.pending_swap) {
            r.pending_swap_restore = None;
            r.pending_swap = false;
            r.entry = format!("{entry:#x}");
            r.delay = delay;
            changed = true;
        }
    }
    if changed {
        save_feedback_buys(&all)?;
    }
    Ok(())
}

fn feedback_record_has_any_spend(key: FeedbackKey) -> Result<bool, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?.iter().any(|r| feedback_key_matches(r, key) && record_has_any_spend(r)))
}

fn has_feedback_buy_record(key: FeedbackKey) -> Result<bool, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?.iter().any(|r| feedback_key_matches(r, key)))
}

fn has_bought_feedback_record(key: FeedbackKey) -> Result<bool, String> {
    let _g = FEEDBACK_BUY_LOCK.lock().map_err(|_| "feedback buy lock poisoned".to_string())?;
    Ok(load_feedback_buys()?.iter().any(|r| feedback_key_matches(r, key) && r.staked_tx.is_none() && r.bought.is_some()))
}

/// True when `key` belongs to an automatic first-buy launch, feedback swap, or feedback buy whose local pending record
/// still needs receipt reconciliation before `inflight::done`. Manual `coins::launch` writes have no pending `FirstBuy`
/// record and therefore still recover through `inflight::pass`.
pub fn is_tracked_auto_coin_inflight(key: &str) -> bool {
    if let Some(entry_hex) = key.strip_prefix("coin launch ") {
        return match store::read_json_strict::<Vec<FirstBuy>>(&first_buys_path(), &unbrowse_files::COIN_FIRST_BUYS) {
            Ok(all) => all.iter().any(|b| b.launch_tx.is_none() && b.entry.eq_ignore_ascii_case(entry_hex)),
            Err(_) => true,
        };
    }
    if let Some(coin_hex) = key.strip_prefix("coin feedback-buy ") {
        let Ok(_g) = FEEDBACK_BUY_LOCK.lock() else { return true };
        return match load_feedback_buys() {
            Ok(all) => all.iter().any(|r| r.staked_tx.is_none() && r.coin.eq_ignore_ascii_case(coin_hex)),
            Err(_) => true,
        };
    }
    if let Some(entry_hex) = key.strip_prefix("swap-feedback-") {
        let Ok(_g) = FEEDBACK_BUY_LOCK.lock() else { return true };
        return match load_feedback_buys() {
            Ok(all) => all
                .iter()
                .any(|r| r.staked_tx.is_none() && (r.pending_swap_restore.is_some() || r.pending_swap) && r.entry.eq_ignore_ascii_case(entry_hex)),
            Err(_) => true,
        };
    }
    false
}

#[cfg(test)]
fn note_feedback_buy_started(key: FeedbackKey, entry: B256, delay: u64, spend: Option<FeedbackAgentSpend>) -> Result<(), String> {
    upsert_feedback_buy(key, entry, delay, None, None, spend, None, None, None)
}

fn note_feedback_swap_started(
    key: FeedbackKey,
    entry: B256,
    delay: u64,
    spend: Option<FeedbackAgentSpend>,
    pending_swap_restore: Option<FeedbackRestore>,
    resume_unb: Option<U256>,
) -> Result<(), String> {
    upsert_feedback_buy(key, entry, delay, None, None, spend, None, pending_swap_restore, resume_unb)
}

fn note_feedback_buy_broadcast(key: FeedbackKey, entry: B256, delay: u64, spend: Option<FeedbackAgentSpend>, pending_restore: Option<FeedbackRestore>) -> Result<(), String> {
    upsert_feedback_buy(key, entry, delay, None, None, spend, pending_restore, None, None)
}

fn note_feedback_bought(key: FeedbackKey, entry: B256, delay: u64, bought: U256, spend: Option<FeedbackAgentSpend>) -> Result<(), String> {
    upsert_feedback_buy(key, entry, delay, Some(bought), None, spend, None, None, None)
}

fn mark_feedback_staked(key: FeedbackKey, entry: B256, tx: &str) -> Result<(), String> {
    upsert_feedback_buy(key, entry, 0, None, Some(tx.to_string()), None, None, None, None)
}

fn clear_feedback_bought(key: FeedbackKey) {
    let Ok(_g) = FEEDBACK_BUY_LOCK.lock() else { return };
    let Ok(mut all) = load_feedback_buys() else { return };
    let len = all.len();
    all.retain(|r| !feedback_key_matches(r, key));
    if all.len() != len {
        let _ = save_feedback_buys(&all);
    }
}

#[cfg(test)]
pub(crate) fn clear_feedback_staked() {
    if let Ok(mut s) = FEEDBACK_STAKED.lock() {
        s.clear();
    }
}

#[cfg(test)]
pub(crate) fn note_feedback_bought_for_test(coin_stakes: Address, coin: Address, wallet: Address, entry: B256, delay: u64, bought: U256) {
    note_feedback_bought((coin_stakes, coin, wallet), entry, delay, bought, None).unwrap();
}

#[cfg(test)]
pub(crate) fn note_feedback_started_for_test(coin_stakes: Address, coin: Address, wallet: Address, entry: B256, delay: u64) {
    note_feedback_buy_started((coin_stakes, coin, wallet), entry, delay, None).unwrap();
}

/// Reserves `(coin_stakes, coin, wallet)` in `FEEDBACK_STAKED` across the entire async check-swap-buy-stake flow so
/// concurrent `verdict: "right"` calls for the same route coin cannot stake twice. Releases the reservation on drop
/// unless `commit()` is called (when stake already exists on chain or after staking lands).
struct FeedbackGuard {
    key: FeedbackKey,
    keep: bool,
}

impl FeedbackGuard {
    fn try_acquire(key: FeedbackKey) -> Result<Option<Self>, String> {
        let mut s = FEEDBACK_STAKED.lock().map_err(|_| "feedback stake guard lock poisoned".to_string())?;
        if s.insert(key) {
            Ok(Some(Self { key, keep: false }))
        } else {
            Ok(None)
        }
    }

    fn commit(&mut self) {
        self.keep = true;
    }
}

impl Drop for FeedbackGuard {
    fn drop(&mut self) {
        if !self.keep {
            if let Ok(mut s) = FEEDBACK_STAKED.lock() {
                s.remove(&self.key);
            }
        }
    }
}

/// Settles any pending `"swap-feedback-<entry>"` and `"feedback-buy"` inflight writes before checking pending coins:
/// returns `Ok(None)` while waiting, `Ok(Some(true))` if a landed buy receipt persisted `bought` units (before
/// `inflight::done`), or `Ok(Some(false))` if clear. When a timed-out swap or buy settles without executing (provably
/// reverted or replaced), releases its persisted `pending_swap_restore` / `pending_restore` cap charge.
async fn settle_feedback_inflight(p: &impl Provider, key: FeedbackKey, coin: Address, entry: B256, delay: u64) -> Result<Option<bool>, String> {
    let swap_key = format!("swap-feedback-{entry:#x}");
    match inflight::settle(p, &swap_key).await? {
        Settled::Waiting(_) => return Ok(None),
        Settled::Landed(_, r) => {
            if r.status() {
                clear_pending_swap_restore(key, entry, delay)?;
            } else {
                restore_pending_feedback_swap(key, entry, delay)?;
            }
            inflight::done(&swap_key)?;
        }
        Settled::Clear => {
            restore_pending_feedback_swap(key, entry, delay)?;
        }
    }
    let buy_key = coin_key("feedback-buy", coin);
    match inflight::settle(p, &buy_key).await? {
        Settled::Waiting(_) => Ok(None),
        Settled::Landed(_, r) => {
            let mut recorded = false;
            if has_feedback_buy_record(key)? {
                if !r.status() {
                    restore_pending_feedback_buy(key, entry, delay)?;
                } else {
                    // Never fall back to `balanceOf` when a landed receipt omits a decodable `Bought` event: recording
                    // `U256::ZERO` preserves the cap charge and blocks a second buy without staking unrelated manual coins.
                    let coins = bought_in(&r, coin, key.2).map(|(_, c)| c).unwrap_or(U256::ZERO);
                    note_feedback_bought(key, entry, delay, coins, None)?;
                    recorded = true;
                }
            }
            inflight::done(&buy_key)?;
            Ok(Some(recorded))
        }
        Settled::Clear => {
            restore_pending_feedback_buy(key, entry, delay)?;
            Ok(Some(false))
        }
    }
}

/// Stakes any completed (or late-landing) feedback buy whose stake transaction failed earlier, so restoring gas budget
/// or RPC connectivity finishes the stake automatically on the next background pass without needing a second `right` verdict.
async fn stake_feedback_buys(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Vec<String> {
    let mut sent = Vec::new();
    let Ok(all) = load_feedback_buys() else { return sent };
    if !all.iter().any(|r| r.staked_tx.is_none()) {
        return sent;
    }
    let (Ok(d), Ok(me)) = (chain.deployed(), owner_signer(keys).map(|s| s.address())) else { return sent };
    let Ok(c) = coins_of(&d) else { return sent };
    let p = ProviderBuilder::new().connect_http(url());
    for rec in all.into_iter().filter(|r| {
        r.staked_tx.is_none()
            && r.coin_stakes.eq_ignore_ascii_case(&format!("{:#x}", c.coin_stakes))
            && r.wallet.eq_ignore_ascii_case(&format!("{me:#x}"))
    }) {
        let (Ok(coin), Ok(entry)) = (rec.coin.parse::<Address>(), rec.entry.parse::<B256>()) else { continue };
        let key = (c.coin_stakes, coin, me);
        let Ok(Some(mut guard)) = FeedbackGuard::try_acquire(key) else { continue };
        if !verify_coin(&p, &d, entry).await.is_ok_and(|v| v.coin == coin) {
            continue;
        }
        let delay = if rec.delay > 0 { rec.delay } else { match fetch_delay(chain, keys).await { Ok(v) => v.max(1), Err(_) => continue } };
        let Ok(Some(recorded)) = settle_feedback_inflight(&p, key, coin, entry, delay).await else { continue };
        let has_bought = rec.bought.is_some() || recorded;
        if CoinStakes::new(c.coin_stakes, &p).lotsOf(coin, me).call().await.is_ok_and(|l| l.iter().any(|x| !x.earning.is_zero() || !x.pending.is_zero())) {
            let _ = mark_feedback_staked(key, entry, "on-chain");
            guard.commit();
            continue;
        }
        let Ok(held) = RouteCoin::new(coin, &p).balanceOf(me).call().await else { continue };
        match pending_feedback_buy(key, held) {
            Ok(Some(units)) => match stake_units(chain, keys, entry, units, delay).await {
                Ok(done) => {
                    let _ = mark_feedback_staked(key, entry, &done.tx);
                    guard.commit();
                    log("Feedback-staked a route coin", "coin", Some(unb_f(units)), &done.tx, Some(format!("staked {:.4} coins of entry {entry:#x} from a pending feedback buy", unb_f(units))));
                    sent.push(done.tx);
                }
                Err(e) => eprintln!("coins: staking the pending feedback buy of entry {entry:#x}: {e}"),
            },
            Ok(None) if has_bought => {
                let _ = mark_feedback_staked(key, entry, "none");
                guard.commit();
            }
            Ok(None) => {
                if let Some(resume_units) = resume_feedback_unb(key).ok().flatten() {
                    let _swap = SWAP_LOCK.lock().await;
                    let units = UNB::new(d.unb, &p).balanceOf(me).call().await.unwrap_or(U256::ZERO).min(resume_units);
                    if units.is_zero() {
                        let _ = restore_feedback_attempt(key, entry, delay, None, 0.0);
                    } else {
                        let buy_key = coin_key("feedback-buy", coin);
                        let note = format!("Resumed feedback stake ({:.4} UNB) for entry {entry:#x} after swap landed", unb_f(units));
                        if let Ok((_, newly_bought)) = buy_units(chain, keys, entry, units, "feedback-buy", false, Some(note)).await {
                            // Only clear `inflight` AFTER `note_feedback_bought` succeeds so a persistence failure never
                            // leaves `resume_unb` active without the in-flight receipt to prevent a second buy.
                            if note_feedback_bought(key, entry, delay, newly_bought, None).is_ok() {
                                let _ = inflight::done(&buy_key);
                                drop(_swap);
                                if let Ok(done) = stake_units(chain, keys, entry, newly_bought, delay).await {
                                    let _ = mark_feedback_staked(key, entry, &done.tx);
                                    guard.commit();
                                    sent.push(done.tx);
                                }
                            }
                        }
                    }
                } else if !feedback_record_has_any_spend(key).unwrap_or(true)
                    && matches!(inflight::settle(&p, &format!("swap-feedback-{entry:#x}")).await, Ok(Settled::Clear))
                {
                    clear_feedback_bought(key);
                }
            }
            Err(e) => eprintln!("coins: reading pending feedback buy of entry {entry:#x}: {e}"),
        }
    }
    sent
}

/// Post-read feedback staking (`coin.use-to-own`, `decide.list-launch-and-use-to-own`): after an agent calls another
/// node's network route, reads the returned content, and confirms it worked well (`unbrowse_judge` `verdict = "right"`),
/// buys that route's coin with `coin_feedback_stake_bps` (1% by default) of spendable wallet balance (auto-swapping
/// missing USDC -> UNB above the gas reserve and dust floor) and stakes it at the owner's fetch exit delay — at most
/// once per route (skipped if this wallet already holds stake in that coin, or if the entry has no coin).
/// When `agent_cap` is `Some((agent_index, cap_usdc))`, shares the agent's unified daily spending cap ledger with paid
/// fetches (`claims::remaining_cap_for_agent` / `claims::reserve_feedback_cap`).
pub async fn feedback_stake(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: B256, agent_cap: Option<(u32, f64)>) -> Result<Option<CoinDone>, String> {
    if let Some((_, cap)) = agent_cap {
        if !(cap.is_finite() && cap > 0.0) {
            return Ok(None);
        }
    }
    let bps = store::load_settings().coin_feedback_stake_bps;
    if bps == 0 {
        return Ok(None);
    }
    let d = chain.deployed()?;
    let Ok(c) = coins_of(&d) else { return Ok(None) };
    let p = ProviderBuilder::new().connect_http(url());
    let me = owner_signer(keys)?.address();
    let coin = RouteCoins::new(c.route_coins, &p).coinOf(entry).call().await.map_err(|e| e.to_string())?;
    if coin == Address::ZERO {
        return Ok(None);
    }
    let coin = verify_coin(&p, &d, entry).await?.coin;
    let key = (c.coin_stakes, coin, me);
    let Some(mut guard) = FeedbackGuard::try_acquire(key)? else {
        return Ok(None);
    };
    if is_feedback_staked_on_disk(key)? {
        guard.commit();
        return Ok(None);
    }
    let lots = CoinStakes::new(c.coin_stakes, &p).lotsOf(coin, me).call().await.map_err(|e| e.to_string())?;
    if lots.iter().any(|l| !l.earning.is_zero() || !l.pending.is_zero()) {
        let _ = mark_feedback_staked(key, entry, "on-chain");
        guard.commit();
        return Ok(None);
    }
    let delay = fetch_delay(chain, keys).await?.max(1);
    let buy_key = coin_key("feedback-buy", coin);
    if settle_feedback_inflight(&p, key, coin, entry, delay).await?.is_none() {
        return Ok(None);
    }
    let held_coins = RouteCoin::new(coin, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?;
    // If an earlier feedback buy landed and its stake failed, stake those exact already-purchased coins instead of buying again.
    let bought = if let Some(pending) = pending_feedback_buy(key, held_coins)? {
        pending
    } else if has_bought_feedback_record(key)? {
        // A feedback buy already landed for this route coin and the owner no longer holds those coins: never buy again.
        return Ok(None);
    } else if let Some(resume_units) = resume_feedback_unb(key)? {
        // An earlier feedback swap already landed and was charged to the daily cap: finish buying with those proceeds
        // directly instead of replanning and charging the same funds twice.
        let _swap = SWAP_LOCK.lock().await;
        let units = UNB::new(d.unb, &p).balanceOf(me).call().await.map_err(|e| e.to_string())?.min(resume_units);
        if units.is_zero() {
            let _ = restore_feedback_attempt(key, entry, delay, None, 0.0);
            return Ok(None);
        }
        let note = format!("Resumed feedback stake ({:.4} UNB) for entry {entry:#x} after swap landed", unb_f(units));
        let (_, newly_bought) = buy_units(chain, keys, entry, units, "feedback-buy", false, Some(note)).await?;
        note_feedback_bought(key, entry, delay, newly_bought, None)?;
        inflight::done(&buy_key)?;
        drop(_swap);
        newly_bought
    } else {
        let _swap = SWAP_LOCK.lock().await;
        let cap_args = match agent_cap {
            Some((idx, cap)) => {
                let epoch = super::current_epoch(chain).await?;
                let (on_chain_spent, on_chain_cap) = super::agent_spend(chain, keys, idx, epoch).await?;
                let payer = super::payer_of(keys, idx, epoch)?;
                let agent_addr = super::agent_signer(keys, idx)?.address();
                if super::check_agent(chain, payer, agent_addr).await.is_err() {
                    return Ok(None);
                }
                let effective_cap = cap.min(on_chain_cap);
                if !(effective_cap.is_finite() && effective_cap > 0.0) {
                    return Ok(None);
                }
                Some((idx, epoch, on_chain_spent, effective_cap))
            }
            None => None,
        };
        let (units, total_usdc, committed_swap_usdc, mut cap_hold) = prepare_auto_stake_unb(chain, keys, bps, cap_args, Some((key, entry, delay)), &format!("feedback-{entry:#x}"), &_swap).await?;
        if units.is_zero() {
            return Ok(None);
        }
        let spend_rec = cap_args.map(|(agent, epoch, _, _)| FeedbackAgentSpend { agent, epoch, spent_usdc: total_usdc });
        let pending_restore = cap_args.map(|(agent, epoch, _, _)| FeedbackRestore { agent, epoch, restore_usdc: committed_swap_usdc });
        let note = format!(
            "Feedback stake ({}% of spendable balance, {:.4} UNB) after verifying network entry {entry:#x}",
            f64::from(bps) / 100.0,
            unb_f(units)
        );
        // Atomically transfer the remaining cap reservation from `cap_hold` to `COIN_FEEDBACK_BUYS` under `LEDGER`
        // so concurrent paid fetches never see a double-count or a zero-count gap.
        let delta = (total_usdc - committed_swap_usdc).max(0.0);
        match cap_hold.as_mut() {
            Some(hold) => hold.commit_to_disk(delta, || note_feedback_buy_broadcast(key, entry, delay, spend_rec, pending_restore))?,
            None => note_feedback_buy_broadcast(key, entry, delay, spend_rec, pending_restore)?,
        }
        drop(cap_hold);
        let (_, newly_bought) = match buy_units(chain, keys, entry, units, "feedback-buy", false, Some(note)).await {
            Ok(bought) => bought,
            Err(e) => {
                if !crate::rpc::unsettled(&e) && matches!(inflight::settle(&p, &buy_key).await, Ok(Settled::Clear)) {
                    let who = cap_args.map(|(agent, epoch, _, _)| (agent, epoch));
                    let _ = restore_feedback_attempt(key, entry, delay, who, committed_swap_usdc);
                }
                return Err(e);
            }
        };
        // Persist exact bought units BEFORE clearing `inflight` so a crash in between recovers from the receipt, never from balance deltas.
        note_feedback_bought(key, entry, delay, newly_bought, spend_rec)?;
        inflight::done(&buy_key)?;
        drop(_swap);
        newly_bought
    };
    let staked = stake_units(chain, keys, entry, bought, delay).await?;
    let _ = mark_feedback_staked(key, entry, &staked.tx);
    guard.commit();
    log("Feedback-staked a route coin", "coin", Some(unb_f(bought)), &staked.tx, Some(format!("staked {:.4} coins of entry {entry:#x} after agent confirmed verdict right", unb_f(bought))));
    Ok(Some(staked))
}

// ---- what the owner holds ----

/// The coins `who` has any position in: staked in, bought for by a fetch or a bounty, or parked for.
async fn coins_held(chain: &Chain, who: Address) -> Result<Vec<Address>, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = ProviderBuilder::new().connect_http(url());
    let mut out = BTreeSet::new();
    let staked = alloy::rpc::types::Filter::new().address(c.coin_stakes).event_signature(CoinStakes::Staked::SIGNATURE_HASH).topic2(who.into_word());
    for l in logs(&p, staked, d.block, None).await? {
        if let Ok(ev) = CoinStakes::Staked::decode_log(&l.inner) {
            out.insert(ev.coin);
        }
    }
    let bought = alloy::rpc::types::Filter::new().address(c.route_coins).event_signature(RouteCoins::Bought::SIGNATURE_HASH).topic3(who.into_word());
    for l in logs(&p, bought, d.block, None).await? {
        if let Ok(ev) = RouteCoins::Bought::decode_log(&l.inner) {
            out.insert(ev.coin);
        }
    }
    let parked = alloy::rpc::types::Filter::new().address(c.coin_fetch).event_signature(CoinFetch::BuyParked::SIGNATURE_HASH).topic2(who.into_word());
    for l in logs(&p, parked, d.block, None).await? {
        if let Ok(ev) = CoinFetch::BuyParked::decode_log(&l.inner) {
            out.insert(ev.coin);
        }
    }
    Ok(out.into_iter().collect())
}

/// One lot of the owner's stake in a coin.
#[derive(Clone, Debug, Serialize)]
pub struct LotView {
    /// Its exit delay, in seconds.
    pub delay: u64,
    /// Coins earning now, and coins staked this epoch that earn from the next.
    pub earning: f64,
    pub pending: f64,
    /// Coins asked back, and when they are ready to take back (a timestamp; 0 when none are).
    pub unstaking: f64,
    pub ready_at: u64,
}

/// Human-readable route identity for an on-chain entry, resolved locally from this node's routes, listing books, and
/// held routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteLabel {
    pub site: String,
    pub what: String,
    pub route_id: Option<String>,
}

/// Resolves every entry this node knows about (`held.json`, `known-listings-*.json`, `listings-*.json`, and local
/// `routes/*.json`) to its site, description, and optional local route id. Local routes win over listings book entries,
/// which win over held routes.
pub fn route_labels(d: &Deployment) -> HashMap<B256, RouteLabel> {
    let mut labels: HashMap<B256, RouteLabel> = HashMap::new();
    for h in store::load_held() {
        if let Ok(entry) = h.entry_id.parse::<B256>() {
            labels.insert(entry, RouteLabel { site: h.site, what: h.description, route_id: None });
        }
    }
    for (entry, (site, what)) in crate::listing::held_names(d) {
        labels.insert(entry, RouteLabel { site, what, route_id: None });
    }
    for r in store::load_routes() {
        let entry_str = r.listing.as_ref().map(|l| l.entry_id.as_str()).or_else(|| r.fetched.as_ref().map(|f| f.entry_id.as_str()));
        if let Some(entry) = entry_str.and_then(|s| s.parse::<B256>().ok()) {
            labels.insert(entry, RouteLabel { site: r.site, what: r.what, route_id: Some(r.id) });
        }
    }
    labels
}

/// What a wallet holds of one coin, for the Money screen.
#[derive(Clone, Debug, Serialize)]
pub struct Holding {
    pub coin: String,
    pub entry: String,
    /// The site (domain) of the route this coin is for, when this node knows its route or listing.
    pub site: Option<String>,
    /// What the route does (its description), when this node knows its route or listing.
    pub what: Option<String>,
    /// This node's local route id for this entry, if the route is kept on this node.
    pub route_id: Option<String>,
    /// `RouteCoins.stateOf`: "trading" or "not launched".
    pub state: &'static str,
    /// Unstaked coins in the wallet.
    pub held: f64,
    pub lots: Vec<LotView>,
    /// What its stake earned from fetches and hasn't claimed, in USDC.
    pub owed_usdc: f64,
    /// USDC a fetch paid for this wallet whose buy is parked, waiting to be completed.
    pub parked_usdc: f64,
    /// Whether the wallet checked the entry (`coin.check`), and whether its latest paid call on it passed: both must
    /// hold for its stake to earn and count.
    pub checked: bool,
    pub latest_passed: bool,
    /// The coin's price now, UNB a coin, and what its staked and unstaked coins are worth at it.
    pub price: f64,
    pub value_unb: f64,
    /// That value in US dollars, estimated at the UNB pool's steady price (R1.30, `Holdings::unb_usd`): none while the
    /// pool has no steady price to say.
    pub value_usd: Option<f64>,
}

/// What the owner's wallets hold in route coins, per coin, and the USDC `coin.split`'s fallback owes the owner as a
/// contributor: what the Money screen shows in place of the bond, vesting and route stakes.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Holdings {
    pub wallet: String,
    pub coins: Vec<Holding>,
    pub owed_as_contributor_usdc: f64,
    /// The exit delay this wallet's fetches stake with, in seconds.
    pub fetch_delay: u64,
    /// What one UNB is worth in US dollars, estimated (`unb_usd`): what each coin's `value_usd` is reckoned at. None while
    /// the UNB pool has no steady price.
    pub unb_usd: Option<f64>,
}

/// What one UNB is worth in USDC, the network's dollar, estimated at the UNB pool's steady price: the UNB one USDC
/// buys there (`IUnbPool.steadyQuoteUnbOut`, its fee included, so what a buyer pays), inverted. An estimate, not a sale:
/// what the owner would get selling depends on the pool when they do. None with no pool, or while the pool has no
/// steady price (its quote is zero then).
pub async fn unb_usd(p: &impl Provider, d: &Deployment) -> Option<f64> {
    if d.pool == Address::ZERO {
        return None;
    }
    let out = UnbPool::new(d.pool, p).steadyQuoteUnbOut(d.usdc_units(1.0)).call().await.ok()?;
    usd_per_unb(unb_f(out))
}

/// The dollars one UNB is worth when one dollar buys `unb_per_usd` of it: none for a quote of nothing.
pub fn usd_per_unb(unb_per_usd: f64) -> Option<f64> {
    (unb_per_usd.is_finite() && unb_per_usd > 0.0).then(|| 1.0 / unb_per_usd)
}

fn state_name(s: u8) -> &'static str {
    match s {
        1 => "trading",
        _ => "not launched",
    }
}

/// What `who` holds in route coins (`Holdings`).
pub async fn holdings_of(chain: &Chain, who: Address) -> Result<Holdings, String> {
    let d = chain.deployed()?;
    let c = coins_of(&d)?;
    let p = ProviderBuilder::new().connect_http(url());
    let rc = RouteCoins::new(c.route_coins, &p);
    let st = CoinStakes::new(c.coin_stakes, &p);
    let f = CoinFetch::new(c.coin_fetch, &p);
    let e = |e: alloy::contract::Error| e.to_string();
    let mut out = Holdings {
        wallet: format!("{who:#x}"),
        owed_as_contributor_usdc: d.usdc_f(f.owedOf(who).call().await.map_err(e)?),
        fetch_delay: st.fetchDelayOf(who).call().await.map_err(e)?,
        unb_usd: unb_usd(&p, &d).await,
        ..Holdings::default()
    };
    let labels = route_labels(&d);
    for coin in coins_held(chain, who).await? {
        let Ok(v) = verify_coin_at(&p, &d, coin).await else { continue };
        let held = RouteCoin::new(coin, &p).balanceOf(who).call().await.map_err(e)?;
        let lots = st.lotsOf(coin, who).call().await.map_err(e)?;
        let owed = st.owedOf(coin, who).call().await.map_err(e)?;
        let latest = st.latestPassed(v.entry, who).call().await.map_err(e)?;
        let price = unb_f(rc.priceOf(coin).call().await.map_err(e)?);
        let staked: U256 = lots.iter().fold(U256::ZERO, |a, l| a + l.earning + l.pending + l.unstaking);
        let label = labels.get(&v.entry);
        out.coins.push(Holding {
            coin: format!("{coin:#x}"),
            entry: format!("{:#x}", v.entry),
            site: label.map(|l| l.site.clone()),
            what: label.map(|l| l.what.clone()),
            route_id: label.and_then(|l| l.route_id.clone()),
            state: state_name(rc.stateOf(coin).call().await.map_err(e)?),
            held: unb_f(held),
            lots: lots.iter().map(|l| LotView { delay: l.delay, earning: unb_f(l.earning), pending: unb_f(l.pending), unstaking: unb_f(l.unstaking), ready_at: l.readyAt }).collect(),
            owed_usdc: d.usdc_f(owed),
            parked_usdc: d.usdc_f(f.parked(coin, who).call().await.map_err(e)?),
            checked: st.checked(v.entry, who).call().await.map_err(e)?,
            latest_passed: latest.passed,
            price,
            value_unb: unb_f(held + staked) * price,
            value_usd: out.unb_usd.map(|usd| unb_f(held + staked) * price * usd),
        });
    }
    Ok(out)
}

/// What the owner's own wallet holds in route coins.
pub async fn holdings(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<Holdings, String> {
    holdings_of(chain, owner_signer(keys)?.address()).await
}

// ---- rank: the stake book, each coin's market, and the cache ----

/// How long a rank is kept before it is read again: a pick reads ranks many times a second, and they move with the
/// chain's blocks, a stake or a trade at a time.
pub const RANK_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a pick waits for ranks it has none of: past this it picks without them, and the read goes on for the next.
pub const RANK_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The stake book read so far, by deployment: read on from where it stopped each time, never from the start again.
static BOOK: LazyLock<tokio::sync::Mutex<Option<(Address, StakeBook)>>> = LazyLock::new(|| tokio::sync::Mutex::new(None));

/// CoinStakes' records in one log, as rank reads them; `None` for any other.
pub fn stake_event(l: &alloy::rpc::types::Log) -> Option<StakeEvent> {
    let t = *l.topic0()?;
    if t == CoinStakes::Staked::SIGNATURE_HASH {
        let ev = CoinStakes::Staked::decode_log(&l.inner).ok()?;
        return Some(StakeEvent::Staked { coin: ev.coin, wallet: ev.wallet, delay: ev.delay, amount: ev.amount });
    }
    if t == CoinStakes::UnstakeRequested::SIGNATURE_HASH {
        let ev = CoinStakes::UnstakeRequested::decode_log(&l.inner).ok()?;
        return Some(StakeEvent::Unstaked { coin: ev.coin, wallet: ev.wallet, delay: ev.delay, amount: ev.amount });
    }
    if t == CoinStakes::Checked::SIGNATURE_HASH {
        let ev = CoinStakes::Checked::decode_log(&l.inner).ok()?;
        return Some(StakeEvent::Checked { entry: ev.entryId, wallet: ev.wallet });
    }
    if t == CoinStakes::LineNoted::SIGNATURE_HASH {
        let ev = CoinStakes::LineNoted::decode_log(&l.inner).ok()?;
        return Some(StakeEvent::Noted { entry: ev.entryId, wallet: ev.wallet, epoch: ev.epoch, passed: ev.passed });
    }
    None
}

/// The stake book up to the followed head: CoinStakes' `Staked`, `UnstakeRequested`, `Checked` and `LineNoted`, read on
/// from where the last read stopped and checked against the second RPC when one is named (`agreed_logs`).
pub async fn stake_book(p: &impl Provider, d: &Deployment, head: &crate::rpc::Head) -> Result<StakeBook, String> {
    let c = coins_of(d)?;
    let Some((to, _)) = head.followed else { return Err("the node can't follow the chain to a finalized head just now".into()) };
    let mut kept = BOOK.lock().await;
    let mut book = match kept.take() {
        Some((s, b)) if s == d.settlement && b.to <= to => b,
        _ => StakeBook { to: d.block.saturating_sub(1), ..StakeBook::default() },
    };
    if book.to < to {
        let topics = vec![
            CoinStakes::Staked::SIGNATURE_HASH,
            CoinStakes::UnstakeRequested::SIGNATURE_HASH,
            CoinStakes::Checked::SIGNATURE_HASH,
            CoinStakes::LineNoted::SIGNATURE_HASH,
        ];
        let filter = alloy::rpc::types::Filter::new().address(c.coin_stakes).event_signature(topics);
        let mut got = super::gas::agreed_logs(p, filter, book.to + 1, to).await?;
        got.sort_by_key(|l| (l.block_number.unwrap_or(0), l.log_index.unwrap_or(0)));
        for l in &got {
            if let Some(ev) = stake_event(l) {
                book.apply(&ev);
            }
        }
        book.to = to;
    }
    *kept = Some((d.settlement, book.clone()));
    Ok(book)
}

/// Samples of each coin's price record the node read, `(timestamp, cumulative)`, oldest first: what the time-weighted
/// price over `rank::coin::RANK_PRICE_WINDOW` is read against once a coin is older than the window.
static SAMPLES: LazyLock<std::sync::Mutex<HashMap<Address, VecDeque<(u64, U256)>>>> = LazyLock::new(Default::default);

/// The most samples kept a coin, at most one a `SAMPLE_EVERY`: a little over two windows.
const SAMPLE_EVERY: u64 = 600;
const SAMPLES_KEPT: usize = (2 * crate::rank::coin::RANK_PRICE_WINDOW / SAMPLE_EVERY) as usize + 2;

fn keep_sample(coin: Address, t: u64, cum: U256) {
    let mut all = SAMPLES.lock().unwrap_or_else(|p| p.into_inner());
    let s = all.entry(coin).or_default();
    if s.back().is_some_and(|(last, _)| t < last + SAMPLE_EVERY) {
        return;
    }
    s.push_back((t, cum));
    while s.len() > SAMPLES_KEPT {
        s.pop_front();
    }
}

/// The newest kept sample of `coin`'s record at or before `t`.
fn sample_before(coin: Address, t: u64) -> Option<(u64, U256)> {
    let all = SAMPLES.lock().unwrap_or_else(|p| p.into_inner());
    all.get(&coin)?.iter().rev().find(|(at, _)| *at <= t).copied()
}

/// The time-weighted price of a coin over the window ending `now` (`rank.score`'s, `RANK_PRICE_WINDOW`), from its
/// price record (`RouteCoins.observe`, ∫ price dt since launch): a coin younger than the window is averaged since its
/// launch (the model's `twap`); one whose record hasn't moved for a window is at the rate it grows at; otherwise the
/// record now against a sample at least a window old, read from the node's own samples or from the chain at a block a
/// window back. With none of those it is averaged over the longest stretch the node has.
pub async fn twap(p: &impl Provider, d: &Deployment, coin: Address, head: &crate::rpc::Head, now: (u64, u64)) -> Result<f64, String> {
    let c = coins_of(d)?;
    let (at, t) = now;
    let w = crate::rank::coin::RANK_PRICE_WINDOW;
    let curve = read_at(head, p, c.route_coins, &RouteCoins::curveOfCall { coin }).await?;
    let cum = read_at(head, p, c.route_coins, &RouteCoins::observeCall { coin }).await?;
    let launched = curve.launchedAt;
    if curve.state == 0 || t <= launched {
        return Ok(0.0);
    }
    keep_sample(coin, t, cum);
    if t - launched <= w {
        return Ok(crate::rank::coin::mean_price(U256::ZERO, launched, cum, t).unwrap_or(0.0));
    }
    let last = read_at(head, p, c.route_coins, &RouteCoins::lastTradeAtCall { coin }).await?;
    if last + w <= t {
        // Unmoved for a window: the rate it grows at is the curve's price.
        return Ok(unb_f(read_at(head, p, c.route_coins, &RouteCoins::priceOfCall { coin }).await?));
    }
    if let Some((t0, c0)) = sample_before(coin, t - w) {
        return Ok(crate::rank::coin::mean_price(c0, t0, cum, t).unwrap_or(0.0));
    }
    // A block about a window back, by the chain's own pace over the last stretch, read there if the RPC keeps it.
    let back = 10_000u64.min(at);
    if back > 0 {
        if let Ok(Some(b)) = p.get_block_by_number((at - back).into()).await {
            let span = t.saturating_sub(b.header.timestamp).max(1);
            let blocks = (w as u128 * back as u128 / span as u128) as u64;
            let then = at.saturating_sub(blocks);
            let req = alloy::rpc::types::TransactionRequest::default().to(c.route_coins).input(RouteCoins::observeCall { coin }.abi_encode().into());
            if let (Ok(got), Ok(Some(tb))) = (p.call(req).block(then.into()).await, p.get_block_by_number(then.into()).await) {
                if let Ok(c0) = RouteCoins::observeCall::abi_decode_returns(&got) {
                    if let Some(m) = crate::rank::coin::mean_price(c0, tb.header.timestamp, cum, t) {
                        return Ok(m);
                    }
                }
            }
        }
    }
    let oldest = {
        let all = SAMPLES.lock().unwrap_or_else(|p| p.into_inner());
        all.get(&coin).and_then(|s| s.front().copied())
    };
    match oldest.and_then(|(t0, c0)| crate::rank::coin::mean_price(c0, t0, cum, t)) {
        Some(m) => Ok(m),
        None => Ok(crate::rank::coin::mean_price(U256::ZERO, launched, cum, t).unwrap_or(0.0)),
    }
}

/// What `counted` (delay-weighted) coins of `coin` are worth as the last out (`rank.last-out`): the sale of `counted`
/// coins after every unstaked coin outside the curve was sold first, before the trade fee, as the curve quotes it at
/// the head.
pub async fn last_out(p: &impl Provider, d: &Deployment, coin: Address, staked: U256, counted: f64, head: &crate::rpc::Head) -> Result<f64, String> {
    let c = coins_of(d)?;
    if !(counted > 0.0) {
        return Ok(0.0);
    }
    let curve = read_at(head, p, c.route_coins, &RouteCoins::curveOfCall { coin }).await?;
    let supply = read_at(head, p, c.route_coins, &RouteCoins::SUPPLYCall {}).await?;
    // Coins still in the curve are none of anyone's.
    let inside = curve.coinReserve;
    let unstaked = supply.saturating_sub(inside).saturating_sub(staked);
    let n = unb_units(counted);
    let gross = |q: RouteCoins::quoteSellReturn| q.unbOut + q.fee;
    let before = read_at(head, p, c.route_coins, &RouteCoins::quoteSellCall { coin, coinsIn: unstaked }).await?;
    let after = read_at(head, p, c.route_coins, &RouteCoins::quoteSellCall { coin, coinsIn: unstaked + n }).await?;
    Ok(unb_f(gross(after).saturating_sub(gross(before))))
}

/// `entry`'s rank at the head, from the stake book and its coin's market (`rank::coin::score`): none for an entry
/// with no coin.
pub async fn rank_of(p: &impl Provider, d: &Deployment, entry: B256, book: &StakeBook, head: &crate::rpc::Head, now: (u64, u64)) -> Result<Rank, String> {
    let c = coins_of(d)?;
    let coin = coin_address(c.route_coins, c.route_coin_implementation, entry);
    if verify_coin(p, d, entry).await.is_err() {
        return Ok(Rank::default());
    }
    let counted = crate::rank::coin::counted_stake(book, entry, coin);
    if counted <= 0.0 {
        return Ok(Rank::default());
    }
    let price = twap(p, d, coin, head, now).await?;
    let supply = unb_f(read_at(head, p, c.route_coins, &RouteCoins::SUPPLYCall {}).await?);
    let out = last_out(p, d, coin, book.staked(coin), counted, head).await?;
    Ok(crate::rank::coin::score(counted, &Market { supply, twap: price, last_out: out }))
}

/// Ranks this node read, by entry, with when.
static RANKS: LazyLock<std::sync::Mutex<HashMap<B256, (std::time::Instant, Rank)>>> = LazyLock::new(Default::default);
/// One refresh at a time.
static REFRESHING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn cached(entries: &[B256]) -> (HashMap<B256, Rank>, Vec<B256>) {
    let all = RANKS.lock().unwrap_or_else(|p| p.into_inner());
    let mut have = HashMap::new();
    let mut stale = Vec::new();
    for e in entries {
        match all.get(e) {
            Some((at, r)) => {
                have.insert(*e, *r);
                if at.elapsed() >= RANK_TTL {
                    stale.push(*e);
                }
            }
            None => stale.push(*e),
        }
    }
    (have, stale)
}

/// Reads `entries`' ranks at a newly followed head and keeps them.
async fn refresh(d: Deployment, entries: Vec<B256>) -> Result<(), String> {
    let _one = REFRESHING.lock().await;
    let (_, stale) = cached(&entries);
    if stale.is_empty() {
        return Ok(());
    }
    let p = ProviderBuilder::new().connect_http(url());
    let head = crate::rpc::Head::follow(&p).await?;
    let book = stake_book(&p, &d, &head).await?;
    let now = head_time(&head, &p).await?;
    for e in stale {
        let r = rank_of(&p, &d, e, &book, &head, now).await.unwrap_or_default();
        RANKS.lock().unwrap_or_else(|p| p.into_inner()).insert(e, (std::time::Instant::now(), r));
    }
    Ok(())
}

/// `entries`' ranks (`rank::coin`), as a pick reads them: the ones kept within `RANK_TTL` at once, and the rest read
/// at a newly followed head, waited for at most `wait`; a read that takes longer goes on for the next pick. An entry
/// with no rank read yet is left out (no rank).
pub async fn ranks(chain: &Chain, entries: &[B256], wait: std::time::Duration) -> HashMap<B256, Rank> {
    let (have, stale) = cached(entries);
    if stale.is_empty() {
        return have;
    }
    let Ok(d) = chain.deployed() else { return have };
    if !d.coins.named() {
        return have;
    }
    let read = tokio::spawn(refresh(d, entries.to_vec()));
    let _ = tokio::time::timeout(wait, read).await;
    cached(entries).0
}

/// Forgets every kept rank and the stake book, for a test that starts a new deployment.
#[cfg(test)]
pub(crate) async fn forget_ranks() {
    RANKS.lock().unwrap_or_else(|p| p.into_inner()).clear();
    *BOOK.lock().await = None;
    SAMPLES.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A route coin's value is shown in UNB and, beside it, in dollars (R1.30): one UNB is worth the inverse of what one
    /// dollar buys at the UNB pool's steady price; a pool that quotes nothing gives no estimate, never a zero.
    #[test]
    fn a_coins_dollars_are_its_unb_at_the_pools_steady_price() {
        assert_eq!(usd_per_unb(2.0), Some(0.5), "a dollar buys 2 UNB: a UNB is half a dollar");
        assert_eq!(usd_per_unb(0.0), None, "no steady price, no estimate");
        assert_eq!(usd_per_unb(f64::NAN), None);
        let value_unb = 1_000.0;
        assert_eq!(usd_per_unb(4.0).map(|usd| value_unb * usd), Some(250.0));
    }

    /// A failed call clears the flag only for a payer whose stake it lets count: the flag set and coins staked.
    #[test]
    fn a_failed_call_is_reported_only_where_stake_counts() {
        assert!(report_due(true, U256::from(1)), "flag set, coins staked: the stake counts, so it is reported");
        assert!(!report_due(true, U256::ZERO), "no stake: nothing in Q to take out");
        assert!(!report_due(false, U256::from(1)), "flag already clear: the stake counts for nothing already");
        assert!(!report_due(false, U256::ZERO), "neither");
    }

    /// A route failing many times in an epoch is reported once for each payer, and again in the next epoch.
    #[test]
    fn a_failed_call_is_reported_once_an_epoch_for_each_entry_and_payer() {
        let (e1, e2) = (B256::repeat_byte(0xa1), B256::repeat_byte(0xa2));
        let (p1, p2) = (Address::repeat_byte(0xb1), Address::repeat_byte(0xb2));
        assert!(first_report(e1, p1, 7_000_001), "the first failure is reported");
        assert!(!first_report(e1, p1, 7_000_001), "the second in the epoch isn't");
        assert!(first_report(e2, p1, 7_000_001), "another entry is its own");
        assert!(first_report(e1, p2, 7_000_001), "another payer is its own");
        assert!(first_report(e1, p1, 7_000_002), "the next epoch reports again");
    }

    /// The clone check is OpenZeppelin's own layout: 77 bytes of runtime, its argument the entry id, and the address
    /// CREATE2 gives that creation code; anything else at the address is no coin.
    /// The listing's first buy is its share of what the wallet holds, rounded down: nothing from an empty wallet or at a
    /// share of 0, and never more than all of it.
    #[test]
    fn the_first_buy_is_its_share_of_the_wallets_unb() {
        let u = |x: u64| U256::from(x);
        assert_eq!(first_buy_units(u(1_000_000), 100), u(10_000), "1%");
        assert_eq!(first_buy_units(u(99), 100), U256::ZERO, "too little rounds to none: launched nothing");
        assert_eq!(first_buy_units(U256::ZERO, 100), U256::ZERO, "no UNB");
        assert_eq!(first_buy_units(u(1_000_000), 0), U256::ZERO, "off");
        assert_eq!(first_buy_units(u(1_000_000), 20_000), u(1_000_000), "never past all of it");
    }

    #[test]
    fn a_coin_is_the_clone_of_the_implementation_at_its_entrys_address() {
        let (factory, implementation, entry) = (Address::repeat_byte(0xfa), Address::repeat_byte(0x1e), B256::repeat_byte(0xe1));
        let runtime = clone_runtime(implementation, entry);
        assert_eq!(runtime.len(), 77);
        assert_eq!(&runtime[10..30], implementation.as_slice());
        assert_eq!(&runtime[45..], entry.as_slice());
        let creation = clone_creation(implementation, entry);
        assert_eq!(&creation[..3], &[0x61, 0x00, 0x4d], "the header returns 77 bytes");
        assert_eq!(&creation[10..], runtime.as_slice());
        assert!(is_clone_of(&runtime, implementation, entry));
        assert!(!is_clone_of(&runtime, Address::repeat_byte(0x1f), entry), "a clone of another implementation");
        assert!(!is_clone_of(&runtime, implementation, B256::repeat_byte(0xe2)), "another entry's clone");
        let mut tampered = runtime.clone();
        tampered[0] ^= 1;
        assert!(!is_clone_of(&tampered, implementation, entry));
        assert!(!is_clone_of(&[], implementation, entry), "no code");
        // The address is CREATE2 over that creation code, salted by the entry, and differs by entry and by factory.
        let at = coin_address(factory, implementation, entry);
        assert_eq!(at, factory.create2(entry, keccak256(&creation)));
        assert_ne!(at, coin_address(factory, implementation, B256::repeat_byte(0xe2)));
        assert_ne!(at, coin_address(Address::repeat_byte(0xfb), implementation, entry));
    }

    /// The clone layout is what the deployed implementation's real clones run: OpenZeppelin's `Clones` at the version
    /// the contracts vendor (5.7), checked against its published creation-code prefix.
    #[test]
    fn the_clone_layout_is_openzeppelins() {
        let creation = clone_creation(Address::ZERO, B256::ZERO);
        assert_eq!(alloy::hex::encode(&creation[..20]), "61004d3d81600a3d39f3363d3d373d3d3d363d73");
        assert_eq!(alloy::hex::encode(&creation[40..55]), "5af43d82803e903d91602b57fd5bf3");
    }

    /// The owner's parked buys are completed, nobody else's, unless the owner turned that on.
    #[test]
    fn parked_buys_are_completed_only_for_the_owners_payers() {
        let (me, granted, stranger) = (Address::repeat_byte(1), Address::repeat_byte(2), Address::repeat_byte(3));
        let own: BTreeSet<Address> = [me, granted].into();
        assert!(completes_for(me, &own, false));
        assert!(completes_for(granted, &own, false), "a wallet the owner's agents pay from is the owner's");
        assert!(!completes_for(stranger, &own, false), "never anyone else's by default");
        assert!(completes_for(stranger, &own, true), "anyone's once coin_complete_others is on");
    }

    /// Lewis, 22 December 2026: "stop the spamming of rpc usage please its overusing it". A node on Arc mainnet holding
    /// 42 route coins nobody was trading sent 4 to 8 `CoinFetch.poke` transactions a minute, each a write and its dozens
    /// of reads, for samples the contract ignores: a coin untraded for a window is read at its price now. A day of
    /// minute-long passes over those coins sends nothing, and neither does a buy refused for something else.
    #[test]
    fn a_coin_nobody_trades_is_never_sampled() {
        let day = 86_400u64;
        let samples_in_a_day = |mean_holds: bool, traded_every: Option<u64>| {
            let (mut last_sample, mut sent) = (None, 0u32);
            for now in (day..2 * day).step_by(60) {
                let last_trade = traded_every.map_or(0, |n| now - now % n);
                if samples_coin(CoinSampling { now, last_trade, last_sample, mean_holds }) {
                    last_sample = Some(now);
                    sent += 1;
                }
            }
            sent
        };
        assert_eq!(samples_in_a_day(true, None), 0, "an untraded coin's mean is its price: a sample changes nothing");
        assert_eq!(samples_in_a_day(false, Some(60)), 0, "the mean isn't what refused the buy");
        let busy = samples_in_a_day(true, Some(60));
        assert!(busy > 0 && u64::from(busy) <= day / FETCH_WINDOW, "a buy held back on a coin that keeps trading is sampled for, once a window at most: {busy}");
    }

    /// `coin_mean_holds` is `CoinFetch._within` the other way round: no mean, or a price past the drift on either side.
    #[test]
    fn a_coins_mean_holds_a_buy_only_past_the_drift() {
        let u = |n: u64| U256::from(n);
        assert!(coin_mean_holds(U256::ZERO, u(5)), "no mean a window old yet");
        assert!(!coin_mean_holds(u(10_000), u(10_000)));
        assert!(!coin_mean_holds(u(10_000), u(10_000 + FETCH_MAX_DRIFT_BPS)) && coin_mean_holds(u(10_000), u(10_001 + FETCH_MAX_DRIFT_BPS)));
        assert!(!coin_mean_holds(u(10_000), u(10_000 - FETCH_MAX_DRIFT_BPS)) && coin_mean_holds(u(10_000), u(9_999 - FETCH_MAX_DRIFT_BPS)));
    }

    #[test]
    fn slippage_takes_a_hundredth_off_a_quote() {
        assert_eq!(at_least(U256::from(10_000u64)), U256::from(9_900u64));
        assert_eq!(at_least(U256::ZERO), U256::ZERO);
    }

    #[test]
    fn plan_auto_stake_sizes_one_percent_across_unb_and_spendable_usdc_with_gas_and_dust_guards() {
        let one_usdc = U256::from(1_000_000u64); // 6 decimals
        let unb_per_usdc = unb_units(10.0); // 10 UNB per $1 USDC
        let min_swap_usdc = U256::from(50_000u64); // $0.05 dust floor
        let gas_reserve = U256::from(250_000u64); // $0.25 gas reserve

        // 1. USDC-only wallet ($100.25 USDC -> $100 spendable -> 1% = $1.00 = 10 UNB -> swaps $1.00).
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: U256::ZERO,
            wallet_usdc: U256::from(100_250_000u64),
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p.swap_usdc, one_usdc, "swaps exact $1.00 USDC to cover 1%");
        assert_eq!(p.spend_unb, unb_units(10.0));

        // 2. UNB-only wallet (1,000 UNB, $0.25 gas-only USDC -> 0 swap, spends 10 UNB).
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: unb_units(1_000.0),
            wallet_usdc: gas_reserve,
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p.swap_usdc, U256::ZERO);
        assert_eq!(p.spend_unb, unb_units(10.0));

        // 3. Mixed wallet where held UNB already covers 1% of total -> 0 swap.
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: unb_units(50.0),
            wallet_usdc: U256::from(100_250_000u64), // $100 spendable = 1000 UNB -> total 1050 UNB -> 1% = 10.5 UNB
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p.swap_usdc, U256::ZERO);
        assert_eq!(p.spend_unb, unb_units(10.5));

        // 4. Mixed wallet where held UNB is partial (4 UNB) and $100 spendable -> target 10.04 UNB, swaps only shortfall.
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: unb_units(4.0),
            wallet_usdc: U256::from(100_250_000u64),
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p.spend_unb, unb_units(10.04));
        assert_eq!(p.swap_usdc, U256::from(604_000u64), "swaps only $0.604 shortfall, not the full target");

        // 5. Dust guard: $2.25 USDC ($2 spendable -> 1% = $0.02 < $0.05 floor) -> 0 swap, 0 spend when UNB=0.
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: U256::ZERO,
            wallet_usdc: U256::from(2_250_000u64),
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p, AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO });

        // 6. Gas reserve strictly preserved: wallet below gas reserve swaps nothing.
        let p = plan_auto_stake(AutoStakeInputs {
            held_unb: U256::ZERO,
            wallet_usdc: U256::from(100_000u64),
            gas_reserve_usdc: gas_reserve,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        });
        assert_eq!(p, AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO });

        // 7. Disabled (bps = 0) and zero pool quote (falls back to held UNB only).
        assert_eq!(
            plan_auto_stake(AutoStakeInputs { held_unb: unb_units(100.0), wallet_usdc: U256::from(100_000_000u64), gas_reserve_usdc: U256::ZERO, unb_per_usdc, one_usdc, min_swap_usdc, bps: 0 }),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO }
        );
        assert_eq!(
            plan_auto_stake(AutoStakeInputs { held_unb: unb_units(100.0), wallet_usdc: U256::from(100_000_000u64), gas_reserve_usdc: U256::ZERO, unb_per_usdc: U256::ZERO, one_usdc, min_swap_usdc, bps: 100 }),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: unb_units(1.0) }
        );
        assert_eq!(
            plan_auto_stake(AutoStakeInputs { held_unb: unb_units(1.0), wallet_usdc: U256::from(100_000_000u64), gas_reserve_usdc: U256::ZERO, unb_per_usdc, one_usdc: U256::ZERO, min_swap_usdc, bps: 100 }),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: unb_units(0.01) }
        );
        // 8. Agent daily cap bounds both swap and UNB spend; zero cap or missing pool quote fails closed.
        let big_usdc = AutoStakeInputs { held_unb: U256::ZERO, wallet_usdc: U256::from(500_000_000u64), gas_reserve_usdc: U256::ZERO, unb_per_usdc, one_usdc, min_swap_usdc, bps: 100 };
        assert_eq!(cap_auto_stake(big_usdc, U256::ZERO), AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO });
        assert_eq!(
            cap_auto_stake(big_usdc, U256::from(1_000_000u64)),
            AutoStakePlan { swap_usdc: U256::from(1_000_000u64), spend_unb: unb_units(10.0) },
            "$1 daily cap clamps a $5 (1% of $500) feedback stake to $1"
        );
        let held_big = AutoStakeInputs { held_unb: unb_units(100_000.0), wallet_usdc: U256::ZERO, gas_reserve_usdc: U256::ZERO, unb_per_usdc, one_usdc, min_swap_usdc, bps: 100 };
        assert_eq!(
            cap_auto_stake(held_big, U256::from(500_000u64)),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: unb_units(5.0) },
            "$0.50 cap also bounds UNB-only feedback stakes"
        );
        // Zero target (bps == 0) returns zero; dust shortfall below min_swap_usdc skips swap and uses held UNB only.
        assert_eq!(
            cap_auto_stake(AutoStakeInputs { bps: 0, ..big_usdc }, U256::from(1_000_000u64)),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO }
        );
        let dust_shortfall = AutoStakeInputs {
            held_unb: unb_units(9.8),
            wallet_usdc: U256::from(500_000_000u64),
            gas_reserve_usdc: U256::ZERO,
            unb_per_usdc,
            one_usdc,
            min_swap_usdc,
            bps: 100,
        };
        assert_eq!(
            cap_auto_stake(dust_shortfall, U256::from(1_000_000u64)),
            AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: unb_units(9.8) },
            "dust shortfall under cap skips swap and spends held UNB"
        );
    }

    /// Concurrent feedback stakes for the same coin cannot overlap; dropping an uncommitted guard frees it for retry,
    /// while committing keeps it blocked once per route. Independent coin transfers are never mistaken for a feedback buy.
    #[test]
    fn feedback_guard_blocks_concurrent_and_committed_stakes() {
        let _home = store::scratch_home("feedback-guard");
        let key = (Address::repeat_byte(0xfa), Address::repeat_byte(0xfb), Address::repeat_byte(0xfd));
        let other_wallet_key = (Address::repeat_byte(0xfa), Address::repeat_byte(0xfb), Address::repeat_byte(0xfe));
        let entry = B256::repeat_byte(0xfc);
        {
            let first = FeedbackGuard::try_acquire(key).unwrap();
            assert!(first.is_some(), "first caller acquires reservation");
            assert!(FeedbackGuard::try_acquire(key).unwrap().is_none(), "concurrent caller is blocked while in flight");
            // Dropped without commit -> released for retry.
        }
        let mut retry = FeedbackGuard::try_acquire(key).unwrap().expect("released after uncommitted drop");
        assert_eq!(pending_feedback_buy(key, U256::from(50u64)).unwrap(), None);
        assert!(!has_feedback_buy_record(key).unwrap());
        assert!(!is_feedback_staked_on_disk(key).unwrap());
        let spend = Some(FeedbackAgentSpend { agent: 1, epoch: 42, spent_usdc: 0.75 });
        let yesterday = Some(FeedbackAgentSpend { agent: 1, epoch: 41, spent_usdc: 0.60 });
        note_feedback_buy_started(key, entry, 3600, yesterday).unwrap();
        assert_eq!(feedback_spent_by_agent(1, 42).unwrap(), 0.0);
        // Retry in today's epoch records today's spend without erasing a second agent's charge on the same coin.
        note_feedback_buy_started(key, entry, 3600, spend).unwrap();
        assert_eq!(feedback_record_spend(key, 1, 42).unwrap(), 0.75);
        assert_eq!(feedback_record_spend(key, 1, 41).unwrap(), 0.60);
        // A second agent retrying on the same route preserves agent 1's swap charge even if agent 2's buy fails cleanly.
        note_feedback_buy_started(key, entry, 3600, Some(FeedbackAgentSpend { agent: 2, epoch: 42, spent_usdc: 0.40 })).unwrap();
        assert_eq!(feedback_spent_by_agent(1, 42).unwrap(), 0.75, "agent 2 retry never erases agent 1 charge");
        assert_eq!(feedback_spent_by_agent(2, 42).unwrap(), 0.40);
        restore_feedback_attempt(key, entry, 3600, Some((2, 42)), 0.0).unwrap();
        assert_eq!(feedback_spent_by_agent(2, 42).unwrap(), 0.0, "agent 2 unsent attempt cleared");
        assert_eq!(feedback_spent_by_agent(1, 42).unwrap(), 0.75, "agent 1 charge survives agent 2 cleanup");
        assert!(has_feedback_buy_record(key).unwrap());
        assert!(!has_bought_feedback_record(key).unwrap());
        assert!(!has_feedback_buy_record(other_wallet_key).unwrap(), "feedback records are scoped to the buying wallet");
        assert_eq!(feedback_spent_by_agent(1, 42).unwrap(), 0.75);
        // Tracked automatic feedback-buy inflight keys stay reserved while pending; unrelated or manual launches do not.
        let fb_key = coin_key("feedback-buy", key.1);
        let launch_key = coin_key("launch", entry);
        assert!(is_tracked_auto_coin_inflight(&fb_key));
        assert!(!is_tracked_auto_coin_inflight(&launch_key), "manual launch without pending FirstBuy recovers in inflight::pass");
        keep_first_buys(&[FirstBuy { entry: format!("{entry:#x}"), coin: format!("{:#x}", key.1), site: None, what: None, bps: 100, unb: 1.0, coins: 0.0, units: String::new(), delay: 3600, launch_tx: None, stake_tx: None, at: 1 }]).unwrap();
        assert!(is_tracked_auto_coin_inflight(&launch_key), "auto first-buy launch with pending FirstBuy waits for launch_listed");
        keep_first_buys(&[FirstBuy { entry: format!("{entry:#x}"), coin: format!("{:#x}", key.1), site: None, what: None, bps: 100, unb: 1.0, coins: 1.0, units: "1".into(), delay: 3600, launch_tx: Some("0x1".into()), stake_tx: None, at: 1 }]).unwrap();
        assert!(!is_tracked_auto_coin_inflight(&launch_key));
        assert!(!is_tracked_auto_coin_inflight("deposit 1"));
        // Without a proven `bought` receipt, balance increases (e.g. independent coin transfer) are NEVER staked.
        assert_eq!(pending_feedback_buy(key, U256::from(80u64)).unwrap(), None);
        note_feedback_bought(key, entry, 3600, U256::from(100u64), spend).unwrap();
        assert!(has_bought_feedback_record(key).unwrap());
        assert!(feedback_buys_path().exists(), "persisted to coin-feedback-buys.json across restarts");
        assert_eq!(pending_feedback_buy(other_wallet_key, U256::from(120u64)).unwrap(), None, "different wallet never stakes another wallet's pending record");
        assert_eq!(pending_feedback_buy(key, U256::from(120u64)).unwrap(), Some(U256::from(100u64)));
        assert_eq!(pending_feedback_buy(key, U256::from(60u64)).unwrap(), Some(U256::from(60u64)));
        assert_eq!(pending_feedback_buy(key, U256::ZERO).unwrap(), None);
        mark_feedback_staked(key, entry, "0xabc").unwrap();
        assert!(!is_tracked_auto_coin_inflight(&fb_key), "staked feedback buy no longer suppresses inflight::pass");
        assert!(!has_bought_feedback_record(key).unwrap());
        assert!(is_feedback_staked_on_disk(key).unwrap(), "durable completion survives unstake + restart");
        assert_eq!(feedback_spent_by_agent(1, 42).unwrap(), 0.75, "daily cap spend survives staking completion");
        // Unified daily cap: persisted feedback spend ($0.75) leaves only $0.25 of a $1.00 cap for BOTH fetches and feedback stakes.
        assert!((super::claims::remaining_cap_for_agent(1, 42, 0.0, 1.0).unwrap() - 0.25).abs() < 1e-9);
        assert!(super::claims::reserve(1, 42, 0.30, 0.0, 1.0, 10.0).is_err(), "fetch cannot exceed cap after feedback spend");
        {
            let _fetch = super::claims::reserve(1, 42, 0.20, 0.0, 1.0, 10.0).expect("fetch within remaining cap");
            assert!((super::claims::remaining_cap_for_agent(1, 42, 0.0, 1.0).unwrap() - 0.05).abs() < 1e-9);
            assert!(super::claims::reserve_feedback_cap(1, 42, 0.10, 0.0, 1.0).is_err(), "in-flight fetch blocks over-cap feedback stake");
            let mut fb = super::claims::reserve_feedback_cap(1, 42, 0.05, 0.0, 1.0).expect("feedback within remaining cap");
            assert!(super::claims::reserve(1, 42, 0.01, 0.0, 1.0, 10.0).is_err(), "in-flight feedback blocks over-cap fetch");
            // Shifting the hold to disk via `commit_to_disk` never double-counts against the already-reserved $0.20 fetch.
            let key2 = (Address::repeat_byte(0xfa), Address::repeat_byte(0xee), Address::repeat_byte(0xfd));
            fb.commit_to_disk(0.05, || {
                note_feedback_buy_broadcast(
                    key2,
                    entry,
                    3600,
                    Some(FeedbackAgentSpend { agent: 1, epoch: 42, spent_usdc: 0.05 }),
                    Some(FeedbackRestore { agent: 1, epoch: 42, restore_usdc: 0.0 }),
                )
            })
            .unwrap();
            assert!(feedback_record_has_any_spend(key2).unwrap());
            assert!((super::claims::remaining_cap_for_agent(1, 42, 0.0, 1.0).unwrap() - 0.0).abs() < 1e-9);
            assert!(super::claims::reserve(1, 42, 0.01, 0.0, 1.0, 10.0).is_err());
            // Settling a timed-out reverted buy releases the buy-only charge back to the agent's cap.
            restore_pending_feedback_buy(key2, entry, 3600).unwrap();
            assert!(!feedback_record_has_any_spend(key2).unwrap());
            // Settling a timed-out swap clears pending_swap while keeping resume_unb ready for automatic buy+stake,
            // whereas a reverted swap releases both the swap charge and resume_unb.
            let swap_key = format!("swap-feedback-{entry:#x}");
            note_feedback_swap_started(
                key2,
                entry,
                3600,
                Some(FeedbackAgentSpend { agent: 1, epoch: 42, spent_usdc: 0.05 }),
                Some(FeedbackRestore { agent: 1, epoch: 42, restore_usdc: 0.0 }),
                Some(U256::from(250u64)),
            )
            .unwrap();
            assert!(is_tracked_auto_coin_inflight(&swap_key));
            assert_eq!(resume_feedback_unb(key2).unwrap(), None, "must not resume before swap settles");
            clear_pending_swap_restore(key2, entry, 3600).unwrap();
            assert!(!is_tracked_auto_coin_inflight(&swap_key));
            // A Clear check after restart must NOT erase `resume_unb` for an already-confirmed swap.
            restore_pending_feedback_swap(key2, entry, 3600).unwrap();
            assert_eq!(resume_feedback_unb(key2).unwrap(), Some(U256::from(250u64)));
            note_feedback_swap_started(
                key2,
                entry,
                3600,
                Some(FeedbackAgentSpend { agent: 1, epoch: 42, spent_usdc: 0.05 }),
                Some(FeedbackRestore { agent: 1, epoch: 42, restore_usdc: 0.0 }),
                Some(U256::from(250u64)),
            )
            .unwrap();
            restore_pending_feedback_swap(key2, entry, 3600).unwrap();
            assert!(!feedback_record_has_any_spend(key2).unwrap());
            assert_eq!(resume_feedback_unb(key2).unwrap(), None);
            // Retry after an earlier landed swap sums prior_same with the new attempt's spend so daily cap is never undercounted.
            assert!((feedback_attempt_total(1.0, 0.0, 1.0) - 2.0).abs() < 1e-9);
            assert!((feedback_attempt_total(0.0, 0.6, 1.0) - 1.0).abs() < 1e-9);
            assert!((feedback_attempt_total(0.0, 1.0, 0.99) - 1.0).abs() < 1e-9);
            // Dropping an uncommitted hold releases its reservation cleanly back to the cap.
            let fb_uncommitted = super::claims::reserve_feedback_cap(1, 42, 0.05, 0.0, 1.0).expect("cap restored after cleanup");
            drop(fb_uncommitted);
            assert!((super::claims::remaining_cap_for_agent(1, 42, 0.0, 1.0).unwrap() - 0.05).abs() < 1e-9);
        }
        assert_eq!(pending_feedback_buy(key, U256::from(100u64)).unwrap(), None);
        clear_feedback_bought(key);
        assert!(!has_feedback_buy_record(key).unwrap());
        assert!(!is_feedback_staked_on_disk(key).unwrap());
        assert_eq!(pending_feedback_buy(key, U256::from(100u64)).unwrap(), None);
        retry.commit();
        drop(retry);
        assert!(FeedbackGuard::try_acquire(key).unwrap().is_none(), "committed key stays blocked");
        FEEDBACK_STAKED.lock().unwrap().remove(&key);
    }

    /// The numbers a deployment is held to are `params.toml`'s, and the client's default exit delay is the contract's.
    #[test]
    fn the_route_coin_numbers_are_the_papers() {
        assert_eq!(ROUTE_COIN.supply, 1_000_000_000);
        assert_eq!(ROUTE_COIN.virtual_unb, 30_000_000);
        assert_eq!((ROUTE_COIN.trade_fee_bps, ROUTE_COIN.snipe_start_bps, ROUTE_COIN.snipe_window), (100, 5_000, 300));
        assert_eq!(ROUTE_COIN.unstake_delay, 86_400);
        assert_eq!((ROUTE_COIN.bounty_lister_share_bps, ROUTE_COIN.bounty_use_cap_bps), (5_000, 500));
        assert_eq!(whole_units(ROUTE_COIN.supply), U256::from(10u64).pow(U256::from(27u64)));
    }

    /// The stake book reads each of CoinStakes' four records from its log, and nothing else.
    #[test]
    fn the_stake_book_reads_coinstakes_own_records() {
        use alloy::primitives::{Log as PLog, LogData};
        let (coin, wallet, entry) = (Address::repeat_byte(0xc0), Address::repeat_byte(1), B256::repeat_byte(0xe0));
        let as_log = |data: LogData| alloy::rpc::types::Log { inner: PLog { address: Address::repeat_byte(0x57), data }, ..Default::default() };
        let staked = CoinStakes::Staked { coin, wallet, from: wallet, delay: 3600, amount: U256::from(5u8) };
        assert_eq!(stake_event(&as_log(staked.encode_log_data())), Some(StakeEvent::Staked { coin, wallet, delay: 3600, amount: U256::from(5u8) }));
        let asked = CoinStakes::UnstakeRequested { coin, wallet, delay: 3600, amount: U256::from(2u8), readyAt: 9 };
        assert_eq!(stake_event(&as_log(asked.encode_log_data())), Some(StakeEvent::Unstaked { coin, wallet, delay: 3600, amount: U256::from(2u8) }));
        let checked = CoinStakes::Checked { entryId: entry, wallet };
        assert_eq!(stake_event(&as_log(checked.encode_log_data())), Some(StakeEvent::Checked { entry, wallet }));
        let noted = CoinStakes::LineNoted { entryId: entry, wallet, epoch: 4, passed: false };
        assert_eq!(stake_event(&as_log(noted.encode_log_data())), Some(StakeEvent::Noted { entry, wallet, epoch: 4, passed: false }));
        let other = CoinStakes::FetchDelaySet { wallet, delay: 60 };
        assert_eq!(stake_event(&as_log(other.encode_log_data())), None);
    }

    #[test]
    fn route_coin_holdings_carry_route_site_and_description() {
        let _home = store::scratch_home("route-coin-labels");
        let d = Deployment { chain_id: 31337, settlement: Address::repeat_byte(0x5e), ..Deployment::default() };
        let e_local = B256::repeat_byte(0x11);
        let e_held = B256::repeat_byte(0x22);
        let e_unknown = B256::repeat_byte(0x33);

        let mut local_route: store::Route = serde_json::from_value(serde_json::json!({
            "id": "r-hn",
            "site": "hn.algolia.com",
            "what": "Search Hacker News stories",
            "method": "GET",
            "path": "/api/v1/search",
            "root": "https://hn.algolia.com/",
            "inputs": [],
            "steps": 1,
            "browser_assisted": false,
            "write": false,
            "provisional": false,
            "learned_at": 1,
            "graph": { "steps": [], "provisional": false }
        }))
        .unwrap();
        local_route.listing = Some(store::Listing { entry_id: format!("{e_local:#x}"), tx: String::new(), listed_at: 1, live: true });
        store::save_route(&local_route).unwrap();

        store::save_held(&[store::HeldRoute {
            entry_id: format!("{e_held:#x}"),
            site: "crates.io".into(),
            contributor: format!("{:#x}", Address::repeat_byte(0xaa)),
            description: "Search Rust crates".into(),
            fee: 0.01,
            held_at: 1,
        }])
        .unwrap();

        let labels = route_labels(&d);
        assert_eq!(
            labels.get(&e_local),
            Some(&RouteLabel { site: "hn.algolia.com".into(), what: "Search Hacker News stories".into(), route_id: Some("r-hn".into()) })
        );
        assert_eq!(
            labels.get(&e_held),
            Some(&RouteLabel { site: "crates.io".into(), what: "Search Rust crates".into(), route_id: None })
        );
        assert_eq!(labels.get(&e_unknown), None);

        let holding = Holding {
            coin: format!("{:#x}", Address::repeat_byte(0xc1)),
            entry: format!("{e_local:#x}"),
            site: labels.get(&e_local).map(|l| l.site.clone()),
            what: labels.get(&e_local).map(|l| l.what.clone()),
            route_id: labels.get(&e_local).and_then(|l| l.route_id.clone()),
            state: "trading",
            held: 10.0,
            lots: vec![],
            owed_usdc: 0.0,
            parked_usdc: 0.0,
            checked: true,
            latest_passed: true,
            price: 0.01,
            value_unb: 0.1,
            value_usd: Some(0.05),
        };
        let v = serde_json::to_value(&holding).unwrap();
        assert_eq!(v["site"], "hn.algolia.com");
        assert_eq!(v["what"], "Search Hacker News stories");
        assert_eq!(v["route_id"], "r-hn");
        crate::apischema::check(&crate::apischema::r("Holding"), &v, &crate::apischema::types()).unwrap();
    }

    #[test]
    fn gas_shortage_during_swap_preparation_arms_funding_backfill() {
        PENDING_LAUNCH_FOR_FUNDS.store(false, std::sync::atomic::Ordering::Relaxed);
        arm_launch_pending_on_gas_error("rpc timeout");
        assert!(!waiting_for_funds(), "non-gas preparation errors do not arm funding watch");
        let gas_err = super::needs_gas(
            &crate::chain::arc::ARC_TESTNET,
            Address::repeat_byte(0x11),
            U256::ZERO,
            U256::from(1_000_000_000_000_000u64),
        );
        arm_launch_pending_on_gas_error(&gas_err);
        assert!(waiting_for_funds(), "gas shortage during swap preparation arms funding watch");
        PENDING_LAUNCH_FOR_FUNDS.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}
