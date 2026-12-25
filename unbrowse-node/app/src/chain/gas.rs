//! Paying for writes: signers, the gas a write needs, the owner told when the node can't pay, and reading logs in
//! windows an RPC accepts, and the activity line each write leaves.

use super::*;

/// About what one of the node's ordinary writes takes: the gas below which the owner is told the node can't pay for
/// its writes (`gas_short`). Each write is still checked against its own estimate as it is sent (`short_of`), and a
/// claim is sized to what the node holds (`claim_fits`).
pub(crate) const WRITE_GAS: u64 = 1_000_000;
/// The gas deploying the tokens, the pool, seeding it, the domain proofs, the four route-coin contracts and Settlement
/// (with the DNSSEC verifier and the listings their constructors make) take together, with room: six
/// contracts, the largest near EIP-170's size, about 4 million each. Re-measure with a devnet deploy (`a_deploy_run_again`).
pub(super) const DEPLOY_GAS: u64 = 45_000_000;

/// A provider that signs as `signer`, paying its own gas. Nothing is checked ahead: each write checks its own gas as
/// it is sent (`rpc::mined!`).
pub(crate) async fn as_signer(signer: PrivateKeySigner) -> Result<impl Provider + WalletProvider<Wallet = crate::rpc::NodeWallet> + Clone, String> {
    paying(signer, 0).await
}

/// The same, once the signer can pay for `gas` ahead of the writes it is for (a deploy's several). On the devnet
/// Anvil's own cheat tops it up when it runs low; on a live network the gas is real and the signer's own, so one that
/// can't pay is told where to get it, and nothing is sent.
pub(super) async fn paying(signer: PrivateKeySigner, gas: u64) -> Result<impl Provider + WalletProvider<Wallet = crate::rpc::NodeWallet> + Clone, String> {
    let me = signer.address();
    let p = ProviderBuilder::new().wallet(signer).connect_http(url());
    match live() {
        // `as_signer` passes `gas = 0`, where `need == 0` can never exceed `bal`: skip the pointless RPC round-trips.
        Some(_) if gas == 0 => {}
        Some(l) => {
            // The node's fee estimates go up to twice the gas price, so the balance must cover that.
            let (bal, price) = tokio::try_join!(
                async { p.get_balance(me).await.map_err(|e| e.to_string()) },
                crate::chain::gas_price(&p),
            )?;
            let need = U256::from(price) * U256::from(gas) * U256::from(2u64);
            if bal < need {
                return Err(needs_gas(l.net, me, bal, need));
            }
        }
        // `UNBROWSE_DEVNET_NO_GAS=1` keeps the devnet from topping this node's key up: a wallet with no gas, as a test
        // of listing and earning without it (spec §76 item 2). Its writes then fail as they would on a live network.
        None if std::env::var("UNBROWSE_DEVNET_NO_GAS").is_ok_and(|v| v.trim() == "1") => {}
        None => {
            let bal = p.get_balance(me).await.map_err(|e| e.to_string())?;
            if bal < U256::from(10u64).pow(U256::from(17u64)) {
                let _: serde_json::Value = p
                    .raw_request("anvil_setBalance".into(), (me, U256::from(10u64).pow(U256::from(19u64))))
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(p)
}

/// Run with each claim pass: a write of the owner's key that has held back every write after it is replaced
/// (`rpc::unstick`). The replacement's hash when there was one.
pub async fn unstick(keys: &(dyn KeyStore + Sync)) -> Result<Option<String>, String> {
    crate::rpc::unstick(&as_signer(owner_signer(keys)?).await?).await
}

/// Checks whether `me` can cover `need` on a live network, using an already-followed finalized head `at` when one is
/// available so `send_write_notifying` doesn't repeat `estimate_gas`, `priced`, or `Head::follow`.
pub(crate) async fn short_of_need<P: Provider>(p: &P, me: Address, need: U256, at: Option<u64>) -> Result<Option<String>, String> {
    let Some(l) = live() else { return Ok(None) };
    let have = match at {
        Some(block) => crate::rpc::agreed_balance_at(p, me, block).await?,
        None => {
            let h = p.get_balance(me).await.map_err(|e| e.to_string())?;
            crate::rpc::second_agrees_on_balance(p, me).await?;
            h
        }
    };
    Ok((have < need).then(|| needs_gas(l.net, me, have, need)))
}

/// Whether `me` can pay for the write `call` on a live network: its own estimate (or the gas it was set to send with,
/// if more), at the most the node signs a unit of gas for now (`rpc::priced`). Checked as each write is sent
/// (`rpc::mined!`), so a write is refused and the owner told where to get gas only when it is that write the node
/// can't pay for. A write whose estimate fails is left to fail as it is sent, with the chain's own reason. Nothing is
/// checked on the devnet, where Anvil tops the signer up. What the node is short of, said as the owner is told it; `None` when it can pay.
pub(crate) async fn short_of<P, D>(call: &alloy::contract::CallBuilder<P, D>, me: Address) -> Result<Option<String>, String>
where
    P: Provider + Clone,
    D: alloy::contract::CallDecoder + Clone,
{
    let Some(l) = live() else { return Ok(None) };
    let Ok(gas) = call.clone().from(me).estimate_gas().await else { return Ok(None) };
    let p = &call.provider;
    // What the chain holds the balance to: the write's gas at the most a unit costs, as the node signs it now
    // (`rpc::priced`), never a price held from before, which can be far from the one the write is signed at.
    let need = crate::rpc::priced(p, gas.max(call.as_ref().gas.unwrap_or(0))).await?.most();
    let have = p.get_balance(me).await.map_err(|e| e.to_string())?;
    crate::rpc::second_agrees_on_balance(p, me).await?;
    Ok((have < need).then(|| needs_gas(l.net, me, have, need)))
}

/// What the pool's first change in a block writes beyond a later change in the same block: the reserves the block
/// began with and the price's running sum and anchors (`UnbPool._snap`, `Twap.note`). An estimate is made against the
/// latest block, where the pool may already have changed, and the write lands in the next, where it may be the first:
/// a write that swaps through the pool (a claim's withholding, `stakeHeld`) is sent with this much more than its
/// estimate, or it runs out of gas once mined. Measured: a one-line claim estimated after a swap in the same block ran
/// out at its estimate of 455,218 (11 November 2026).
pub(crate) const FIRST_IN_BLOCK_GAS: u64 = 150_000;

/// The gas limit for a write that may swap through the pool: its estimate, an eighth more, and `FIRST_IN_BLOCK_GAS`;
/// `None` when the estimate fails, so the write goes out as it is and fails with the chain's own reason. Gas a write
/// doesn't use isn't paid.
pub(crate) async fn swap_limit<P, D>(call: &alloy::contract::CallBuilder<P, D>) -> Option<u64>
where
    P: Provider + Clone,
    D: alloy::contract::CallDecoder + Clone,
{
    let est = call.estimate_gas().await.ok()?;
    Some(est.saturating_add(est / 8).saturating_add(FIRST_IN_BLOCK_GAS))
}

/// Whether the write `call` would go out now: the node can pay for it.
pub(crate) async fn can_send<P, D>(call: &alloy::contract::CallBuilder<P, D>, me: Address) -> Result<(), String>
where
    P: Provider + Clone,
    D: alloy::contract::CallDecoder + Clone,
{
    match short_of(call, me).await? {
        None => Ok(()),
        Some(short) => Err(short),
    }
}

/// What the node's key can't pay, on a live network: the gas it has and about what one write needs, when it has less.
/// `None` on the devnet, where Anvil tops the key up, and whenever it can pay. The same test `paying` makes before a
/// write, asked ahead so the node can say it once and wait rather than fail write after write.
pub async fn gas_short(keys: &(dyn KeyStore + Sync)) -> Result<Option<GasShort>, String> {
    let Some(l) = live() else { return Ok(None) };
    let me = owner_signer(keys)?.address();
    let p = ProviderBuilder::new().connect_http(url());
    let have = p.get_balance(me).await.map_err(|e| e.to_string())?;
    let price = crate::chain::gas_price(&p).await?;
    let need = U256::from(price) * U256::from(WRITE_GAS) * U256::from(2u64);
    Ok((have < need).then(|| GasShort { have: gas_f(have), need: gas_f(need), why: needs_gas(l.net, me, have, need), chain_id: l.net.chain_id }))
}

/// A key that can't pay a write on a live network.
#[derive(Clone, Debug, Serialize)]
pub struct GasShort {
    pub have: f64,
    pub need: f64,
    /// What the owner is told: how much, and where to get more.
    pub why: String,
    pub chain_id: u64,
}

/// The words of `needs_gas` that say so, kept here so its message and whoever reads it can't drift apart.
const FOR_GAS: &str = "USDC for gas on";

/// Whether `error` is a write the node stopped itself because its key can't pay the gas (`needs_gas`): nothing was sent.
pub fn stopped_for_gas(error: &str) -> bool {
    error.contains(FOR_GAS)
}

/// What an address that can't pay a write's gas on a live network is told: how much it has, about how much the write
/// needs, and where it gets more. Arc's gas is USDC, 18 decimals at the native level.
pub(crate) fn needs_gas(net: &arc::Network, who: Address, have: U256, need: U256) -> String {
    let get = match net.faucet {
        Some(f) => format!("get {} USDC (its gas) for {who:#x} from {f}", net.name),
        None => format!("send USDC (its gas) to {who:#x} on {}", net.name),
    };
    format!("{who:#x} has {} {FOR_GAS} {} and a write needs about {}: {get}", gas_f(have), net.name, gas_f(need).max(0.000001))
}

/// The most blocks one `eth_getLogs` may span: Arc's RPC refuses a wider range, so a history longer than this is
/// read in windows of it.
pub(super) const LOG_WINDOW: u64 = 10_000;

/// Inclusive block windows covering `from..=to`, none wider than `LOG_WINDOW`.
pub(super) fn log_windows(from: u64, to: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut start = from;
    while start <= to {
        let end = start.saturating_add(LOG_WINDOW - 1).min(to);
        out.push((start, end));
        if end == u64::MAX {
            break;
        }
        start = end + 1;
    }
    out
}

/// Every `event` the Settlement contract logged from block `from` to `to` (the head when `None`), read in windows
/// the RPC accepts.
pub(super) async fn settlement_logs(
    p: &impl Provider,
    d: &Deployment,
    event: FixedBytes<32>,
    from: u64,
    to: Option<u64>,
) -> Result<Vec<alloy::rpc::types::Log>, String> {
    logs(p, alloy::rpc::types::Filter::new().address(d.settlement).event_signature(event), from, to).await
}

/// The chain's gas price, read at most once every `GAS_PRICE_HOLD` on a live chain. Every claim pass, stake pass, gas
/// check and earnings view asked for it (22 of an idle node's 256 requests in four minutes), and Arc's price, in USDC,
/// barely moves; a public RPC's rate limit was spent on it. What it prices is an estimate or a threshold (whether a claim
/// is worth its gas, whether a write is affordable): a write itself is priced when it is sent. A devnet reads it every
/// time.
pub async fn gas_price(p: &impl Provider) -> Result<u128, String> {
    const GAS_PRICE_HOLD: Duration = Duration::from_secs(30);
    static HELD: std::sync::Mutex<Option<(u128, std::time::Instant)>> = std::sync::Mutex::new(None);
    let live = live().is_some();
    if live {
        if let Some((price, at)) = *HELD.locked() {
            if at.elapsed() < GAS_PRICE_HOLD {
                return Ok(price);
            }
        }
    }
    let price = p.get_gas_price().await.map_err(|e| e.to_string())?;
    if live {
        *HELD.locked() = Some((price, std::time::Instant::now()));
    }
    Ok(price)
}

/// The most bytes one `eth_getLogs` answer is read to (R11-CHAIN-2): a larger one is never decoded (`proof::fetch`).
pub(crate) const MAX_LOG_BYTES: usize = 8 << 20;
/// The most logs one window's answer may hold, and one read (every window of it) in all.
pub(crate) const MAX_LOGS_PER_WINDOW: usize = 10_000;
pub(crate) const MAX_LOGS_PER_READ: usize = 200_000;
/// The narrowest window an answer over the caps is split down to before the read gives up.
pub(crate) const MIN_LOG_SPAN: u64 = 16;
/// How an error begins when an RPC's logs are more than the node reads.
pub(crate) const LOGS_OVER_CAP: &str = "the RPC's logs are more than the node reads at once";

/// The logs `filter` matches in blocks `start..=end`, asked of the RPC at `url` and read within `MAX_LOG_BYTES` and
/// `MAX_LOGS_PER_WINDOW` (R11-CHAIN-2): an answer over either is never kept; the window is halved and each half asked
/// again, down to `MIN_LOG_SPAN` blocks, past which the read gives up with `LOGS_OVER_CAP`. A window refused because the
/// RPC hasn't caught up with the head is asked again after a backoff.
#[cfg(test)]
pub(crate) async fn window_logs(url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, start: u64, end: u64) -> Result<Vec<alloy::rpc::types::Log>, String> {
    window_read(url, filter, start, end).await.map(|(logs, _)| logs)
}

/// `window_logs`, and whether the RPC answered with a list every time: a `null` reads as no logs, but it isn't one to
/// keep (`LogWindows`).
async fn window_read(url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, start: u64, end: u64) -> Result<(Vec<alloy::rpc::types::Log>, bool), String> {
    let (mut out, mut listed) = (Vec::new(), true);
    let mut todo = vec![(start, end)];
    while let Some((a, b)) = todo.pop() {
        let f = filter.clone().from_block(a).to_block(b);
        let params = serde_json::json!([f]);
        let mut tries = 0u32;
        let got = loop {
            match crate::proof::fetch(url, "eth_getLogs", params.clone(), MAX_LOG_BYTES).await {
                Ok(crate::proof::Answer::Refused(e)) if tries < 3 && e.contains("-32014") => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250 << tries)).await;
                }
                Ok(crate::proof::Answer::Value(v)) => {
                    let n = v.as_array().map_or(0, Vec::len);
                    break if n > MAX_LOGS_PER_WINDOW { None } else { Some(serde_json::from_value::<Vec<alloy::rpc::types::Log>>(v).map_err(|e| format!("eth_getLogs: {e}"))?) };
                }
                Ok(crate::proof::Answer::Null) => {
                    listed = false;
                    break Some(Vec::new());
                }
                Ok(crate::proof::Answer::Refused(e)) => return Err(format!("eth_getLogs: {e}")),
                Err(e) if e.contains("more than") => break None,
                Err(e) => return Err(e),
            }
        };
        match got {
            Some(logs) => out.extend(logs),
            None if b - a + 1 > MIN_LOG_SPAN => {
                let mid = a + (b - a) / 2;
                // The later half second, so the earlier is read first.
                todo.push((mid + 1, b));
                todo.push((a, mid));
            }
            None => return Err(format!("{LOGS_OVER_CAP}: over {MAX_LOG_BYTES} bytes or {MAX_LOGS_PER_WINDOW} logs in blocks {a} to {b}")),
        }
        if out.len() > MAX_LOGS_PER_WINDOW {
            return Err(format!("{LOGS_OVER_CAP}: over {MAX_LOGS_PER_WINDOW} logs in blocks {start} to {end}"));
        }
    }
    Ok((out, listed))
}

/// `filter` written one way whatever order its values come in: alloy keeps an address or topic list in a set whose order
/// changes from one filter to the next, so the same filter written as it is was a new one each time. A history with
/// two topics or more was then read again from the deployment's block on most passes.
fn filter_key(filter: &alloy::rpc::types::Filter) -> Result<String, String> {
    let mut v = serde_json::to_value(filter).map_err(|e| e.to_string())?;
    let sort = |list: &mut serde_json::Value| {
        if let Some(l) = list.as_array_mut() {
            l.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    };
    if let Some(a) = v.get_mut("address") {
        sort(a);
    }
    // The topics' own order says which topic each is; only the values of one are in no order.
    if let Some(topics) = v.get_mut("topics").and_then(|t| t.as_array_mut()) {
        topics.iter_mut().for_each(sort);
    }
    Ok(v.to_string())
}

/// Every log `filter` matches from block `from` to `to` (the head when `None`), read from the node's own RPC in windows
/// it accepts, each answer bounded (`window_logs`) and the read in all held to `MAX_LOGS_PER_READ` (R11-CHAIN-2). On a
/// live network a history read before is asked again only from where it was read to (`held_logs`).
pub(crate) async fn logs(
    p: &impl Provider,
    filter: alloy::rpc::types::Filter,
    from: u64,
    to: Option<u64>,
) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let to = match to {
        Some(t) => t,
        None => p.get_block_number().await.map_err(|e| e.to_string())?,
    };
    held_logs(&crate::chain::url(), live().map(|l| l.net.chain_id), &filter, from, to).await
}

/// How many blocks below the head a held history stops at, so they are read again on the next read: an RPC behind a
/// load balancer can answer from a node a block or two behind, and a chain whose blocks become final later could still
/// drop them. Arc's are final as they are committed; this is `anchor::HEAD_SKEW`, under one window to read again.
pub(crate) const LOGS_REREAD: u64 = 64;
/// How many histories are held at once, at most: each is one filter from one block (a handful per node, each the
/// owner's own events, so few logs). Past it the one read longest ago is let go (`make_room`): letting them all go
/// made every other history start again from the deployment's block.
const LOGS_HELD: usize = 256;

/// A history of one filter's logs read from block `from` to block `to`.
struct Held {
    to: u64,
    logs: Vec<alloy::rpc::types::Log>,
    /// When it was last read.
    used: std::time::Instant,
}

/// Lets go of the history read longest ago when `held` is full and `key` isn't in it.
fn make_room(held: &mut std::collections::HashMap<String, Held>, key: &str) {
    if held.len() < LOGS_HELD || held.contains_key(key) {
        return;
    }
    if let Some(oldest) = held.iter().min_by_key(|(_, h)| h.used).map(|(k, _)| k.clone()) {
        held.remove(&oldest);
    }
}

/// How long a window of logs kept on disk stands before it is read again: an RPC that once answered a window wrongly
/// is asked afresh within a week, as a restart used to ask it. To ask at once: stop the node, delete the file, start it.
const WINDOW_KEPT_SECS: u64 = 7 * 86_400;
/// The most logs a kept window holds; a fuller one is read again after a restart.
const WINDOW_KEPT_LOGS: usize = 1_000;
/// The most windows kept, and the most logs in all of them. Past either, what is past its week goes, and then nothing
/// more is kept until something does.
const WINDOWS_KEPT: usize = 50_000;
const WINDOWS_KEPT_LOGS: usize = MAX_LOGS_PER_READ;

/// One full window of final blocks as one RPC answered it, a line of `<chain>/log-windows.jsonl`. `key` is a hash of the
/// chain, the RPC, the filter and the blocks, so an RPC address that carries a key isn't written down.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct KeptWindow {
    key: FixedBytes<32>,
    at: u64,
    logs: Vec<alloy::rpc::types::Log>,
}

/// The full, final windows of logs this node has read, kept through a restart. A history is held in memory only
/// (`HELD_LOGS`, and the cursors of reputation and the stake book), so each restart read every window since the
/// deployment again: 332 a filter two weeks after Arc mainnet's, about a dozen filters, twice with a second RPC.
pub(crate) struct LogWindows {
    path: std::path::PathBuf,
    chain_id: u64,
    kept: Mutex<std::collections::HashMap<FixedBytes<32>, (u64, Vec<alloy::rpc::types::Log>)>>,
}

/// Whether a window kept at `at` still stands.
fn window_stands(at: u64) -> bool {
    store::now().saturating_sub(at) < WINDOW_KEPT_SECS
}

impl LogWindows {
    /// The windows kept at `path`; the file is written again without what is past `WINDOW_KEPT_SECS` or doesn't read.
    pub(crate) fn open(path: std::path::PathBuf, chain_id: u64) -> LogWindows {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let line = |l: &str| serde_json::from_value::<KeptWindow>(unbrowse_files::LOG_WINDOWS.decode(l.as_bytes()).ok()?).ok();
        let lines: Vec<KeptWindow> = text.lines().filter_map(line).filter(|w| window_stands(w.at)).collect();
        if lines.len() != text.lines().count() {
            let _ = std::fs::remove_file(&path);
            append_windows(&path, &lines);
        }
        LogWindows { path, chain_id, kept: Mutex::new(lines.into_iter().map(|w| (w.key, (w.at, w.logs))).collect()) }
    }

    fn key(&self, url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, start: u64, end: u64) -> Option<FixedBytes<32>> {
        Some(keccak256(serde_json::to_vec(&(self.chain_id, url.as_str(), filter_key(filter).ok()?, start, end)).ok()?))
    }

    fn get(&self, url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, start: u64, end: u64) -> Option<Vec<alloy::rpc::types::Log>> {
        self.kept.locked().get(&self.key(url, filter, start, end)?).filter(|(at, _)| window_stands(*at)).map(|(_, logs)| logs.clone())
    }

    /// Keeps `logs` for blocks `start..=end` on a chain known to reach `head`: only a full window, all of it
    /// `LOGS_REREAD` below `head` or more, since a narrower one is never asked for again and a newer one may still change.
    fn keep(&self, url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, (start, end): (u64, u64), head: u64, logs: &[alloy::rpc::types::Log]) {
        if end - start + 1 != LOG_WINDOW || end.saturating_add(LOGS_REREAD) > head || logs.len() > WINDOW_KEPT_LOGS {
            return;
        }
        let Some(key) = self.key(url, filter, start, end) else { return };
        let mut kept = self.kept.locked();
        if kept.get(&key).is_some_and(|(at, had)| had == logs && window_stands(*at)) {
            return;
        }
        let full = |k: &std::collections::HashMap<_, (u64, Vec<_>)>| k.len() >= WINDOWS_KEPT || k.values().map(|(_, l)| l.len()).sum::<usize>() + logs.len() > WINDOWS_KEPT_LOGS;
        // What it replaces goes first, so an answer put right has the room it had.
        kept.remove(&key);
        if full(&kept) {
            kept.retain(|_, (at, _)| window_stands(*at));
            if full(&kept) {
                return;
            }
        }
        let at = store::now();
        kept.insert(key, (at, logs.to_vec()));
        append_windows(&self.path, &[KeptWindow { key, at, logs: logs.to_vec() }]);
    }
}

/// Adds `windows` to the file at `path`. One that can't be written is only read from the RPC again after a restart.
fn append_windows(path: &std::path::Path, windows: &[KeptWindow]) {
    use std::io::Write;
    if windows.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = unbrowse_files::private::dir_at(dir);
    }
    let Ok(mut f) = unbrowse_files::private::open(path, true) else { return };
    for w in windows {
        if let Ok(mut line) = unbrowse_files::LOG_WINDOWS.to_vec(w) {
            line.push(b'\n');
            let _ = f.write_all(&line);
        }
    }
}

/// The live network's kept windows, read from disk the first time; `None` on the devnet, which keeps nothing.
fn windows() -> Option<std::sync::Arc<LogWindows>> {
    static OPEN: Mutex<Option<std::sync::Arc<LogWindows>>> = Mutex::new(None);
    let chain_id = live()?.net.chain_id;
    let path = dir().join("log-windows.jsonl");
    let mut open = OPEN.locked();
    if let Some(w) = open.as_ref().filter(|w| w.path == path) {
        return Some(w.clone());
    }
    let w = std::sync::Arc::new(LogWindows::open(path, chain_id));
    *open = Some(w.clone());
    Some(w)
}

/// The histories read on the live network, by chain, start block and filter.
static HELD_LOGS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Held>>> = std::sync::LazyLock::new(Default::default);

/// `logs_at`, holding what was read on the chain `held_on` (a live network's; `None`, the devnet, holds nothing) so the
/// same history read again asks the RPC only for the blocks past it. Each claim pass reads the coins' and Settlement's
/// events from the deployment's block five times or more (`send_own_held`, `complete_own_buys`, `coins_held`), and each
/// read was every window since the deployment: 54 requests each three days after Arc testnet's, and 17 more each day.
/// A held history is kept to `LOGS_REREAD` below the block read to, and those blocks are read again each time.
///
/// A read that fails part-way (an RPC that turns the node away for its rate past every retry, as a public RPC shared by
/// several nodes on one address does) keeps the windows it finished, so the next read asks only for the rest: a fresh
/// node's first read is every window since the deployment, and one that started again from the deployment's block on
/// each try met the limit at the same window every time and never joined.
pub(crate) async fn held_logs(url: &crate::proof::Url, held_on: Option<u64>, filter: &alloy::rpc::types::Filter, from: u64, to: u64) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let Some(chain_id) = held_on else { return logs_at(url, filter, from, to).await };
    let key = format!("{chain_id}/{from}/{}", filter_key(filter)?);
    let below = |logs: &[alloy::rpc::types::Log], last: u64| logs.iter().filter(|l| l.block_number.is_some_and(|b| b <= last)).cloned().collect::<Vec<_>>();
    let (start, mut out) = match HELD_LOGS.locked().get_mut(&key) {
        Some(h) => {
            h.used = std::time::Instant::now();
            if h.to >= to {
                return Ok(below(&h.logs, to));
            }
            (h.to + 1, h.logs.clone())
        }
        None => (from, Vec::new()),
    };
    let (got, read_to, failed) = logs_read(url, filter, start, to, windows().as_deref().map(|k| (k, to))).await;
    out.extend(got);
    if out.len() > MAX_LOGS_PER_READ {
        return Err(failed.unwrap_or_else(|| format!("{LOGS_OVER_CAP}: over {MAX_LOGS_PER_READ} logs in one read")));
    }
    // Held up to the last window read whole, and never within `LOGS_REREAD` of the head; with no window read, what was
    // held stays as it was.
    let read_to = if failed.is_none() { Some(to) } else { read_to };
    if let Some(keep_to) = read_to.map(|r| r.min(to.saturating_sub(LOGS_REREAD))).filter(|k| *k >= from && *k + 1 >= start) {
        let mut held = HELD_LOGS.locked();
        make_room(&mut held, &key);
        held.insert(key, Held { to: keep_to, logs: below(&out, keep_to), used: std::time::Instant::now() });
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

/// The logs `filter` matches from `from` to `to`, for a reader that keeps its own place and never asks for the same
/// blocks twice: nothing is held in memory for it (`HELD_LOGS` is for a history read again from one block). `head` is
/// the chain's, which a reader that goes in steps is well below: its steps' last windows are kept too.
pub(crate) async fn logs_once(filter: &alloy::rpc::types::Filter, from: u64, to: u64, head: u64) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let (out, _, failed) = logs_read(&crate::chain::url(), filter, from, to, windows().as_deref().map(|k| (k, head))).await;
    failed.map_or(Ok(out), Err)
}

/// `logs` asked of the RPC at `url`.
pub(crate) async fn logs_at(url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, from: u64, to: u64) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let (out, _, failed) = logs_read(url, filter, from, to, windows().as_deref().map(|k| (k, to))).await;
    failed.map_or(Ok(out), Err)
}

/// `logs_at` as far as it got: the logs of every window read whole, the last block those windows cover (`None` when
/// none was), and why the read stopped, if it did before `to`. A window in `kept` isn't asked for again,
/// and one read whole is put there, held to the chain's head as it is known beside it.
async fn logs_read(url: &crate::proof::Url, filter: &alloy::rpc::types::Filter, from: u64, to: u64, kept: Option<(&LogWindows, u64)>) -> (Vec<alloy::rpc::types::Log>, Option<u64>, Option<String>) {
    let mut out = Vec::new();
    let mut read_to = None;
    for (start, end) in log_windows(from, to) {
        match kept.and_then(|(k, _)| k.get(url, filter, start, end)) {
            Some(logs) => out.extend(logs),
            None => match window_read(url, filter, start, end).await {
                Ok((logs, listed)) => {
                    if let Some((k, head)) = kept.filter(|_| listed) {
                        k.keep(url, filter, (start, end), head, &logs);
                    }
                    out.extend(logs)
                }
                Err(e) => return (out, read_to, Some(e)),
            },
        }
        if out.len() > MAX_LOGS_PER_READ {
            return (out, read_to, Some(format!("{LOGS_OVER_CAP}: over {MAX_LOGS_PER_READ} logs in one read")));
        }
        read_to = Some(end);
    }
    (out, read_to, None)
}

/// How an error from `agreed_logs` begins when the second RPC's logs differ from the first's.
pub(crate) const LOGS_DISAGREE: &str = "the second RPC's logs differ from the first's";

/// `logs` from `from` to `to`, checked against the owner's second RPC over the same blocks when one is named
/// (R10-CHAIN-2): window by window, each answer bounded as `logs` bounds it, the same logs, each by its block, index,
/// transaction, address, topics and data, or an error that begins with `LOGS_DISAGREE`. With no second RPC, the first's
/// logs, on its word.
pub(crate) async fn agreed_logs(_p: &impl Provider, filter: alloy::rpc::types::Filter, from: u64, to: u64) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let first = crate::chain::url();
    let Some(second) = crate::rpc::second_url()? else { return logs_at(&first, &filter, from, to).await };
    agreed_logs_of(&first, &second, &filter, from, to, windows().as_deref()).await
}

/// `agreed_logs` of the RPCs at `first` and `second`. A window both gave alike is kept for each; one they differ on is
/// kept for neither. A kept window may be one RPC's answer alone (`logs_at`), so when they differ over one that was kept
/// both are asked again before they are said to disagree: one bad answer kept would refuse this read for a week.
async fn agreed_logs_of(first: &crate::proof::Url, second: &crate::proof::Url, filter: &alloy::rpc::types::Filter, from: u64, to: u64, kept: Option<&LogWindows>) -> Result<Vec<alloy::rpc::types::Log>, String> {
    let mut out = Vec::new();
    for (start, end) in log_windows(from, to) {
        let second_said = |e: String| if e.starts_with(LOGS_OVER_CAP) { e } else { format!("the second RPC didn't answer: {e}") };
        let had = |url| kept.and_then(|k| k.get(url, filter, start, end));
        let read = |url, had: Option<Vec<_>>| async move {
            match had {
                Some(logs) => Ok((logs, true)),
                None => window_read(url, filter, start, end).await,
            }
        };
        let (a, b) = (had(first), had(second));
        let from_kept = a.is_some() || b.is_some();
        let (ours, theirs) = tokio::join!(read(first, a), read(second, b));
        let ((mut ours, mut listed), (mut theirs, mut theirs_listed)) = (ours?, theirs.map_err(second_said)?);
        if from_kept && !same_logs(&ours, &theirs) {
            let (x, y) = tokio::join!(read(first, None), read(second, None));
            ((ours, listed), (theirs, theirs_listed)) = (x?, y.map_err(second_said)?);
        }
        if !same_logs(&ours, &theirs) {
            return Err(format!("{LOGS_DISAGREE} over blocks {start} to {end} ({} against {})", ours.len(), theirs.len()));
        }
        if let Some(k) = kept.filter(|_| listed && theirs_listed) {
            k.keep(first, filter, (start, end), to, &ours);
            k.keep(second, filter, (start, end), to, &theirs);
        }
        out.extend(ours);
        if out.len() > MAX_LOGS_PER_READ {
            return Err(format!("{LOGS_OVER_CAP}: over {MAX_LOGS_PER_READ} logs in one read"));
        }
    }
    Ok(out)
}

/// Whether two RPCs gave the same logs, in whatever order.
pub(crate) fn same_logs(a: &[alloy::rpc::types::Log], b: &[alloy::rpc::types::Log]) -> bool {
    let keys = |ls: &[alloy::rpc::types::Log]| {
        let mut k: Vec<String> = ls
            .iter()
            .map(|l| serde_json::json!([l.block_number, l.block_hash, l.log_index, l.transaction_hash, l.inner.address, l.inner.data.topics(), l.inner.data.data]).to_string())
            .collect();
        k.sort();
        k
    };
    keys(a) == keys(b)
}

pub(crate) fn log(what: &str, kind: &str, unb_amount: Option<f64>, tx: &str, note: Option<String>) {
    store::log_activity(&Activity {
        at: store::now(),
        who: "You".into(),
        site: "Settlement".into(),
        what: what.into(),
        kind: kind.into(),
        result: "done".into(),
        ms: None,
        unb: unb_amount,
        tx: Some(tx.into()),
        note,
    });
}

#[cfg(test)]
mod gas_price_tests {
    use super::*;

    /// A devnet's gas price is read every time (its chain is driven by hand); only a live chain holds it.
    #[tokio::test]
    async fn a_devnet_reads_the_gas_price_every_time() {
        assert!(live().is_none(), "tests run on the devnet");
        let price = |p: u64| (200, format!(r#"{{"jsonrpc":"2.0","id":0,"result":"{p:#x}"}}"#));
        let (url, taken) = crate::rpc::tests::scripted_rpc(vec![price(7), price(9)]).await;
        let p = ProviderBuilder::new().connect_http(url);
        assert_eq!(gas_price(&p).await.unwrap(), 7);
        assert_eq!(gas_price(&p).await.unwrap(), 9, "not the one read before");
        assert_eq!(taken.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A reader past `LOGS_HELD` costs the history read longest ago, never all of them: letting every history go made
    /// each start again from the deployment's block, thousands of `eth_getLogs` at once (Arc mainnet, 22 December 2026).
    #[test]
    fn one_history_too_many_lets_go_of_only_the_oldest() {
        let start = std::time::Instant::now();
        let held_at = |i: u64| Held { to: i, logs: Vec::new(), used: start + Duration::from_secs(i) };
        let mut held: std::collections::HashMap<String, Held> = (0..LOGS_HELD as u64).map(|i| (format!("h{i}"), held_at(i))).collect();
        make_room(&mut held, "h7");
        assert_eq!(held.len(), LOGS_HELD, "one already held needs no room");
        make_room(&mut held, "new");
        assert_eq!(held.len(), LOGS_HELD - 1);
        assert!(!held.contains_key("h0") && held.contains_key("h1"), "the one read longest ago went");
    }

    /// The `fromBlock` of every `eth_getLogs` asked of a loopback RPC that answers each with one log at that block, whose
    /// transaction is `tx`.
    async fn logs_rpc(tx: u8) -> (crate::proof::Url, std::sync::Arc<Mutex<Vec<u64>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let (mut got, mut buf) = (Vec::new(), vec![0u8; 16 * 1024]);
                let body = loop {
                    let n = conn.read(&mut buf).await.unwrap_or(0);
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    match text.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str::<serde_json::Value>(b).ok()) {
                        Some(b) => break b,
                        None if n == 0 => return,
                        None => {}
                    }
                };
                let from = body["params"][0]["fromBlock"].as_str().unwrap().to_string();
                seen.locked().push(u64::from_str_radix(from.trim_start_matches("0x"), 16).unwrap());
                let log = serde_json::json!({"address": Address::repeat_byte(1), "topics": [], "data": "0x", "blockNumber": from, "blockHash": FixedBytes::<32>::ZERO, "transactionHash": FixedBytes::<32>::repeat_byte(tx), "transactionIndex": "0x0", "logIndex": "0x0", "removed": false});
                let reply = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": [log]}).to_string();
                let _ = conn.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await;
            }
        });
        (url, asked)
    }

    /// A node that restarts asks the RPC only for the windows it hadn't read whole: `LogWindows` opened again from its
    /// file is the restart. The last, partial window is always asked for, as is any other filter's.
    #[tokio::test]
    async fn a_restart_reads_no_full_window_of_logs_again() {
        let dir = std::env::temp_dir().join(format!("unb-log-windows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("log-windows.jsonl");
        let (url, asked) = logs_rpc(1).await;
        let filter = alloy::rpc::types::Filter::new().address(Address::repeat_byte(1));
        let kept = LogWindows::open(path.clone(), 5042);
        let (first, _, failed) = logs_read(&url, &filter, 5, 35_000, Some((&kept, 35_000))).await;
        assert!(failed.is_none() && first.len() == 4, "{failed:?}");
        assert_eq!(std::mem::take(&mut *asked.locked()), vec![5, 10_005, 20_005, 30_005]);

        let kept = LogWindows::open(path.clone(), 5042);
        let (again, _, _) = logs_read(&url, &filter, 5, 35_000, Some((&kept, 35_000))).await;
        assert_eq!(again, first, "the same logs, from the file");
        assert_eq!(std::mem::take(&mut *asked.locked()), vec![30_005], "only the window that wasn't full");
        logs_read(&url, &filter.clone().address(Address::repeat_byte(2)), 5, 10_100, Some((&kept, 10_100))).await;
        assert_eq!(std::mem::take(&mut *asked.locked()), vec![5, 10_005], "another filter is another window");

        // A full window within `LOGS_REREAD` of the head may still change, and one past its week is asked afresh.
        logs_read(&url, &filter, 100_000, 109_999, Some((&kept, 109_999))).await;
        let mut old: Vec<KeptWindow> = std::fs::read_to_string(&path).unwrap().lines().map(|l| serde_json::from_value(unbrowse_files::LOG_WINDOWS.decode(l.as_bytes()).unwrap()).unwrap()).collect();
        assert_eq!(old.len(), 4, "the window at the head wasn't kept");
        old.iter_mut().for_each(|w| w.at = store::now() - WINDOW_KEPT_SECS);
        std::fs::remove_file(&path).unwrap();
        append_windows(&path, &old);
        assert!(LogWindows::open(path, 5042).kept.locked().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two RPCs that differ on a window have neither answer kept, so the window is asked of both again; two that agree
    /// are each asked once.
    #[tokio::test]
    async fn only_a_window_both_rpcs_agree_on_is_kept() {
        let dir = std::env::temp_dir().join(format!("unb-log-agreed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kept = LogWindows::open(dir.join("log-windows.jsonl"), 5042);
        let filter = alloy::rpc::types::Filter::new().address(Address::repeat_byte(1));
        let ((a, asked_a), (b, asked_b), (c, _)) = (logs_rpc(1).await, logs_rpc(1).await, logs_rpc(2).await);
        for _ in 0..2 {
            assert!(agreed_logs_of(&a, &c, &filter, 0, 10_063, Some(&kept)).await.unwrap_err().starts_with(LOGS_DISAGREE));
        }
        assert_eq!(asked_a.locked().len(), 2, "asked again after a disagreement");
        for _ in 0..2 {
            agreed_logs_of(&a, &b, &filter, 0, 10_063, Some(&kept)).await.unwrap();
        }
        assert_eq!(asked_b.locked().iter().filter(|f| **f == 0).count(), 1, "an agreed window is read once");

        // An answer the first RPC gave alone, wrong, and kept: both are asked again, agree, and the right one is kept.
        let bad: Vec<alloy::rpc::types::Log> = Vec::new();
        kept.keep(&a, &filter, (20_000, 29_999), 40_000, &bad);
        assert_eq!(agreed_logs_of(&a, &b, &filter, 20_000, 30_100, Some(&kept)).await.unwrap().len(), 2);
        assert_eq!(kept.get(&a, &filter, 20_000, 29_999).unwrap().len(), 1, "the kept answer is put right");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same filter is one history however its values were put together: alloy keeps them in a set whose order changes
    /// from one filter to the next, so a filter with four topics was read afresh on most passes. A value under another
    /// topic is another filter.
    #[test]
    fn a_filter_is_one_history_in_whatever_order_its_values_come() {
        let topics = |shift: u8| (0..8u8).map(|i| FixedBytes::<32>::repeat_byte((i + shift) % 8)).collect::<Vec<_>>();
        let made = |shift: u8| alloy::rpc::types::Filter::new().address((0..5u8).map(|i| Address::repeat_byte((i + shift) % 5)).collect::<Vec<_>>()).event_signature(topics(shift)).topic2(topics(shift + 1));
        let keys: std::collections::HashSet<String> = (0..64).map(|i| filter_key(&made(i)).unwrap()).collect();
        assert_eq!(keys.len(), 1);
        let one = FixedBytes::<32>::repeat_byte(1);
        let f = alloy::rpc::types::Filter::new;
        assert_ne!(filter_key(&f().topic1(one)).unwrap(), filter_key(&f().topic2(one)).unwrap());
    }
}
