//! Entries on chain: listing and delisting routes, the node's fee, roots and domains.

use super::*;

pub fn entry_id(route_id: &str) -> FixedBytes<32> {
    keccak256(format!("unbrowse/entry/{route_id}").as_bytes())
}

/// The entry a body is paid under (`Listings.entryIdOf`): `keccak256("unbrowse/content/" ‖ contentId)`. Every entry is
/// a body's, credited to the earliest signed listing of it shown at a claim (R2.18); a route is listed by signing a
/// listing, with nothing written to the chain (R2.15). Identical bodies are one entry (R2.21).
pub fn content_entry_id(content_id: &str) -> FixedBytes<32> {
    keccak256(format!("unbrowse/content/{content_id}").as_bytes())
}

/// The `Listings` contract Settlement made (`listings()`).
pub async fn listings_of(p: &impl Provider, d: &Deployment) -> Result<Address, String> {
    if let Some(a) = fixed(d.settlement, "listings") {
        return Ok(a);
    }
    let a = LeanSettlement::new(d.settlement, p).listings().call().await.map_err(|e| e.to_string())?;
    keep_fixed(d.settlement, "listings", a);
    Ok(a)
}

/// A wallet's detail fee on the chain (`feeOf`): zero for one that never set it, as a wallet that lists with no gas
/// doesn't (its listing's terms carry its price).
pub async fn fee_of_wallet(chain: &Chain, who: Address) -> Result<U256, String> {
    let d = chain.deployed()?;
    let p = ProviderBuilder::new().connect_http(url());
    LeanSettlement::new(d.settlement, &p).feeOf(who).call().await.map_err(|e| e.to_string())
}

/// The stand-in body tests list a route by (`list_entry`, tests only): a content id named for the route.
#[cfg(test)]
pub fn test_content(route_id: &str) -> String {
    format!("sha256:{:x}", keccak256(route_id.as_bytes()))
}

/// The entry tests pay for a route listed with `list_entry`: its stand-in body's.
#[cfg(test)]
pub fn test_entry(route_id: &str) -> FixedBytes<32> {
    content_entry_id(&test_content(route_id))
}

/// Lists `route_id` as tests list one: a signed listing of its stand-in body (`test_content`) under a root this wallet
/// posts, shown to `Listings` at once (`show`), which credits the body's entry to this wallet as a first claim would.
/// What tests from before signed listings did with `listEntry`, which this deployment has none of.
#[cfg(test)]
pub async fn list_entry(chain: &Chain, keys: &(dyn KeyStore + Sync), route_id: &str, site: &str, what: &str) -> Result<String, String> {
    use crate::listing::{Price, SignedListing, Terms};
    let d = chain.deployed()?;
    let key = owner_signer(keys)?;
    let p = as_signer(key.clone()).await?;
    let fee = LeanSettlement::new(d.settlement, &p).feeOf(key.address()).call().await.map_err(|e| e.to_string())?;
    let listing = SignedListing {
        route_id: route_id.into(),
        site: site.into(),
        content_id: test_content(route_id),
        agent_id: crate::listing::own_identity(chain, keys, "test").await?,
        version: 1,
        supersedes: None,
        terms: Terms { description: what.into(), response: None, price: if fee.is_zero() { Price::default() } else { Price::listed(fee) } },
        sig: String::new(),
    }
    .signed(&key, &domain(&d))?;
    let leaf = listing.leaf(&domain(&d));
    post_root(chain, keys, leaf).await?;
    let proven = crate::listing::Proven { listing: listing.clone(), leaf, root: leaf, index: 0, proof: vec![] };
    // Kept in the node's book, as its own listings are, under the root it posted.
    let mut book = crate::listing::load_book(chain);
    book.listings.push(crate::listing::Kept { listing, leaf, root: Some(leaf) });
    book.roots.push(crate::listing::Posted { root: leaf, leaves: vec![leaf], block: root_block(chain, leaf).await?, tx: String::new() });
    crate::listing::keep_book(chain, &book);
    let ls = ListingsDigest::new(listings_of(&p, &d).await?, &p);
    Ok(send!(ls.show(vec![proven.shown()?]), "showing the listing"))
}

/// A route listed with `list_entry`'s entry on the chain (tests only).
#[cfg(test)]
pub async fn entry(chain: &Chain, route_id: &str) -> Result<Option<EntryView>, String> {
    Ok(entry_by_hash(chain, test_entry(route_id)).await?.map(|(_, e)| e))
}

/// Puts an entry of this wallet's back in the live set after it delisted it or left (`relistEntry`, R2.16).
pub async fn relist_entry(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: FixedBytes<32>, what: &str) -> Result<String, String> {
    let d = chain.deployed()?;
    let p = as_signer(owner_signer(keys)?).await?;
    let tx = send!(LeanSettlement::new(d.settlement, &p).relistEntry(entry), "relisting the entry");
    log(&format!("Relisted {what}"), "list", None, &tx, None);
    Ok(tx)
}

/// Sets the node's detail fee: one write reprices every route it lists.
pub async fn set_fee(chain: &Chain, keys: &(dyn KeyStore + Sync), fee: f64, why: Option<String>) -> Result<String, String> {
    let d = chain.deployed()?;
    let p = as_signer(owner_signer(keys)?).await?;
    let tx = send!(LeanSettlement::new(d.settlement, &p).setFee(d.fee_units(fee)), "setting the fee");
    log(&format!("Priced your routes at {fee} USDC a fetch"), "list", None, &tx, why);
    Ok(tx)
}

/// The node's detail fee on the chain.
pub async fn fee_of(chain: &Chain, keys: &(dyn KeyStore + Sync)) -> Result<f64, String> {
    let d = chain.deployed()?;
    let me = owner_signer(keys)?.address();
    let p = ProviderBuilder::new().connect_http(url());
    LeanSettlement::new(d.settlement, &p).feeOf(me).call().await.map(|f| d.usdc_f(f)).map_err(|e| e.to_string())
}

pub async fn latest_block(chain: &Chain) -> Result<u64, String> {
    chain.deployed()?;
    ProviderBuilder::new().connect_http(url()).get_block_number().await.map_err(|e| e.to_string())
}

/// The paid fetches of this node's entries claimed after `from_block`, and the block the count ends on.
pub async fn paid_since(chain: &Chain, keys: &(dyn KeyStore + Sync), from_block: u64) -> Result<(u64, u64), String> {
    use alloy::sol_types::SolEvent;
    let d = chain.deployed()?;
    let me = owner_signer(keys)?.address();
    let p = ProviderBuilder::new().connect_http(url());
    let s = LeanSettlement::new(d.settlement, &p);
    let latest = p.get_block_number().await.map_err(|e| e.to_string())?;
    let from = from_block.max(d.block) + 1;
    if from > latest {
        return Ok((0, latest));
    }
    let logs = settlement_logs(&p, &d, LeanSettlement::Claimed::SIGNATURE_HASH, from, Some(latest)).await?;
    let mut mine: std::collections::HashMap<FixedBytes<32>, bool> = Default::default();
    let mut lines = 0;
    for l in logs {
        let Ok(ev) = LeanSettlement::Claimed::decode_log(&l.inner) else { continue };
        let is_mine = match mine.get(&ev.entryId) {
            Some(m) => *m,
            None => {
                let m = s.entry(ev.entryId).call().await.map_err(|e| e.to_string())?.contributor == me;
                *mine.entry(ev.entryId).or_insert(m)
            }
        };
        lines += u64::from(is_mine);
    }
    Ok((lines, latest))
}

/// Takes a credited entry of this wallet's out of the live set (`delistEntry`). A listing no claim has shown yet has no
/// entry to delist: it is withdrawn between nodes (R2.16).
/// What the wallet an entry is credited to sends to take it off the chain, or with `back` to put it back: the contract
/// takes either from that wallet alone, and the node holds no key of a wallet linked to it.
pub fn entry_call(chain: &Chain, entry: FixedBytes<32>, back: bool) -> Result<(Address, alloy::primitives::Bytes), String> {
    use alloy::sol_types::SolCall;
    let d = chain.deployed()?;
    let data = if back { LeanSettlement::relistEntryCall { entryId: entry }.abi_encode() } else { LeanSettlement::delistEntryCall { entryId: entry }.abi_encode() };
    Ok((d.settlement, data.into()))
}

pub async fn delist_entry(chain: &Chain, keys: &(dyn KeyStore + Sync), entry: FixedBytes<32>, what: &str) -> Result<String, String> {
    let d = chain.deployed()?;
    let p = as_signer(owner_signer(keys)?).await?;
    let tx = send!(LeanSettlement::new(d.settlement, &p).delistEntry(entry), "delisting the entry");
    log(&format!("Delisted {what}"), "list", None, &tx, Some("Its coin stays: it trades and its stake earns from any call still paid on it".into()));
    Ok(tx)
}


#[derive(Serialize)]
pub struct EntryView {
    pub live: bool,
    pub fee: f64,
    /// The hash of the entry's domain in its canonical form (`domain_hash`).
    #[serde(skip)]
    pub domain_hash: FixedBytes<32>,
}

/// The hash the contract keys an entry's domain by: its `canonicalDomain` (ASCII lowercase, no trailing dot), hashed.
pub fn domain_hash(domain: &str) -> FixedBytes<32> {
    let d = domain.strip_suffix('.').unwrap_or(domain);
    keccak256(d.to_ascii_lowercase().as_bytes())
}


/// A broadcast `Listings.show` write persisted (with its signed raw bytes for idempotent rebroadcast) before broadcast
/// so a timeout or crash never lets `delist_route` treat an unmined entry as absent and never leaves a pre-broadcast
/// crash stuck on a quiet node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingShow {
    pub entry: String,
    pub signer: String,
    pub nonce: u64,
    pub tx: String,
    #[serde(default)]
    pub at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw: String,
    /// Other transactions signed by this node at the same `(signer, nonce)`: once one is proven final, `tx` can never land.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<String>,
}

static PENDING_SHOW_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn pending_shows_path() -> std::path::PathBuf {
    dir().join("listing-shows.json")
}

fn load_pending_shows() -> Result<Vec<PendingShow>, String> {
    store::read_json_strict(&pending_shows_path(), &unbrowse_files::LISTING_SHOWS)
}

fn save_pending_shows(all: &[PendingShow]) -> Result<(), String> {
    store::write_json(&pending_shows_path(), &unbrowse_files::LISTING_SHOWS, &all.to_vec())
}

fn note_pending_shows(entries: &[FixedBytes<32>], signer: Address, nonce: u64, tx: FixedBytes<32>, raw: &[u8]) -> Result<(), String> {
    let _g = PENDING_SHOW_LOCK.lock().map_err(|_| "pending show lock poisoned".to_string())?;
    let mut all = load_pending_shows()?;
    let signer_hex = format!("{signer:#x}");
    let tx_hex = format!("{tx:#x}");
    let raw_hex = if raw.is_empty() { String::new() } else { format!("0x{}", hex::encode(raw)) };
    let now = store::now();
    for &entry in entries {
        let entry_hex = format!("{entry:#x}");
        all.retain(|p| !p.entry.eq_ignore_ascii_case(&entry_hex));
        all.push(PendingShow { entry: entry_hex, signer: signer_hex.clone(), nonce, tx: tx_hex.clone(), at: now, raw: raw_hex.clone(), others: Vec::new() });
    }
    save_pending_shows(&all)
}

/// Returns the tx hash of a pending `Listings.show` at `(signer, nonce)` older than `after` seconds so `rpc::unstick`
/// can replace an underpriced or mempool-rejected show with a no-op at that nonce (`note_pending_show_nonce` records
/// the replacement, and `settle_pending_show` clears the pending show once the no-op is proven final).
pub fn stuck_pending_show(signer: Address, nonce: u64, now: u64, after: u64) -> Option<FixedBytes<32>> {
    if !pending_shows_path().exists() {
        return None;
    }
    let _g = PENDING_SHOW_LOCK.lock().ok()?;
    let signer_hex = format!("{signer:#x}");
    load_pending_shows()
        .ok()?
        .into_iter()
        .find(|p| p.signer.eq_ignore_ascii_case(&signer_hex) && p.nonce == nonce && now.saturating_sub(p.at) >= after)
        .and_then(|p| p.tx.parse().ok())
}

/// Records that the node signed another transaction `tx` at `signer`'s `nonce`, so a pending show at that nonce can
/// be cleared once `tx` is proven final against its block (`settle_pending_show`).
pub fn note_pending_show_nonce(signer: Address, nonce: u64, tx: FixedBytes<32>) -> Result<(), String> {
    if !pending_shows_path().exists() {
        return Ok(());
    }
    let _g = PENDING_SHOW_LOCK.lock().map_err(|_| "pending show lock poisoned".to_string())?;
    let mut all = load_pending_shows()?;
    let signer_hex = format!("{signer:#x}");
    let tx_hex = format!("{tx:#x}");
    let mut changed = false;
    for p in all.iter_mut().filter(|p| p.signer.eq_ignore_ascii_case(&signer_hex) && p.nonce == nonce && !p.tx.eq_ignore_ascii_case(&tx_hex)) {
        if !p.others.iter().any(|o| o.eq_ignore_ascii_case(&tx_hex)) {
            p.others.push(tx_hex.clone());
            changed = true;
        }
    }
    if changed {
        save_pending_shows(&all)?;
    }
    Ok(())
}

fn clear_pending_shows(entries: &[FixedBytes<32>]) {
    let Ok(_g) = PENDING_SHOW_LOCK.lock() else { return };
    let Ok(mut all) = load_pending_shows() else { return };
    let before = all.len();
    for &entry in entries {
        let entry_hex = format!("{entry:#x}");
        all.retain(|p| !p.entry.eq_ignore_ascii_case(&entry_hex));
    }
    if all.len() != before {
        let _ = save_pending_shows(&all);
    }
}

/// Settles any broadcast `Listings.show` transaction for `entry` using the same block-proof rules as `inflight::settle`:
/// clears the record ONLY when its own receipt or a replacement transaction signed by this node at the same nonce is
/// finalized AND proven against its block (`proof::prove_on` with `Proven::agreed`). Never clears on one RPC's unproved
/// receipt or bare finalized nonce, and rebroadcasts the signed bytes while the nonce is still unused.
pub async fn settle_pending_show(chain: &Chain, entry: FixedBytes<32>) -> Result<(), String> {
    let entry_hex = format!("{entry:#x}");
    let pending = {
        let _g = PENDING_SHOW_LOCK.lock().map_err(|_| "pending show lock poisoned".to_string())?;
        load_pending_shows()?.into_iter().find(|p| p.entry.eq_ignore_ascii_case(&entry_hex))
    };
    let Some(ps) = pending else { return Ok(()) };
    if chain.deployed().is_err() {
        return Err(format!("showing entry {entry_hex} ({}) is still pending on chain; wait for it to settle before delisting", ps.tx));
    }
    let (Ok(signer), Ok(tx)) = (ps.signer.parse::<Address>(), ps.tx.parse::<FixedBytes<32>>()) else {
        clear_pending_shows(&[entry]);
        return Ok(());
    };
    let p = ProviderBuilder::new().connect_http(url());
    let require_agreed = crate::rpc::second_rpc_state().0 == "named";
    if let Some(r) = p.get_transaction_receipt(tx).await.map_err(|e| e.to_string())? {
        let r = crate::rpc::finalized(&p, r).await.map_err(|_| format!("showing entry {entry_hex} ({tx:#x}) is waiting for finality; retry shortly"))?;
        let at = r.block_number.ok_or("the receipt names no block")?;
        let proven = match crate::proof::prove_on(&p, tx, at, None).await {
            Ok(crate::proof::Inclusion::Proven(proven)) if !require_agreed || proven.agreed => Some(proven.ran),
            Ok(crate::proof::Inclusion::Proven(_)) | Ok(crate::proof::Inclusion::Unprovable(_)) => None,
            Err(_) => return Err(format!("showing entry {entry_hex} ({tx:#x}) could not be proven yet; retry shortly")),
        };
        return match crate::inflight::verdict(r.status(), proven) {
            crate::inflight::Verdict::Landed | crate::inflight::Verdict::Reverted => {
                clear_pending_shows(&[entry]);
                Ok(())
            }
            crate::inflight::Verdict::Contradicted => {
                crate::rpc::halt(&format!("the RPC's receipt for {tx:#x} says {} and its block says otherwise", r.status()));
                Err(format!("showing entry {entry_hex} ({tx:#x}) contradicted its block"))
            }
            crate::inflight::Verdict::Waiting => Err(format!("showing entry {entry_hex} ({tx:#x}) cannot be proven against its block yet; wait for finality proof before delisting")),
        };
    }
    for h in ps.others.iter().filter_map(|s| s.parse::<FixedBytes<32>>().ok()) {
        let Some(r) = p.get_transaction_receipt(h).await.map_err(|e| e.to_string())? else { continue };
        let Ok(r) = crate::rpc::finalized(&p, r).await else { continue };
        let Some(at) = r.block_number else { continue };
        if matches!(crate::proof::prove_on(&p, h, at, None).await, Ok(crate::proof::Inclusion::Proven(other)) if !require_agreed || other.agreed) {
            clear_pending_shows(&[entry]);
            return Ok(());
        }
    }
    let settled_nonce = p.get_transaction_count(signer).block_id(crate::rpc::SETTLED).await.map_err(|e| e.to_string())?;
    if settled_nonce <= ps.nonce {
        // Rebroadcast the exact signed bytes (idempotent at `ps.nonce`) so a crash between recording and broadcast still mines.
        if !ps.raw.is_empty() {
            if let Ok(bytes) = hex::decode(ps.raw.trim_start_matches("0x")) {
                let _ = p.send_raw_transaction(&bytes).await;
            }
        }
        return Err(format!("showing entry {entry_hex} ({tx:#x}) is still pending on chain; wait for it to settle before delisting"));
    }
    // Nonce advanced without a proven receipt or a proven replacement of the node's own: never clear on one RPC's word,
    // but let the owner release it through `chain_kept_release` after verifying an external replacement on chain.
    Err(format!(
        "showing entry {entry_hex} ({tx:#x}) has no proven receipt or proven replacement at nonce {}; once verified on chain, release it with `unbrowse-node chain kept release \"listing-show {entry_hex}\"`",
        ps.nonce
    ))
}

/// Looks up a pending `Listings.show` record by its `chain_kept_release` key (`"listing-show <entry_hex>"`).
pub fn pending_show_by_key(key: &str) -> Option<PendingShow> {
    let entry_hex = key.strip_prefix("listing-show ")?;
    load_pending_shows().ok()?.into_iter().find(|p| p.entry.eq_ignore_ascii_case(entry_hex))
}

/// Releases a pending `Listings.show` record on the owner's explicit `chain_kept_release` confirmation.
pub fn release_pending_show_by_key(key: &str) -> Result<Option<PendingShow>, String> {
    let Some(entry_hex) = key.strip_prefix("listing-show ") else {
        return Ok(None);
    };
    let entry: FixedBytes<32> = entry_hex.parse().map_err(|_| format!("invalid listing-show entry key: {key}"))?;
    let Some(ps) = pending_show_by_key(key) else {
        return Err(format!("no pending show of {key} is kept"));
    };
    clear_pending_shows(&[entry]);
    Ok(Some(ps))
}

/// Maximum entries per `Listings.show` transaction so an accumulated credit backlog never exceeds `MAX_WRITE_GAS`.
const MAX_SHOW_BATCH: usize = 8;

/// Shows `proven` listings to `Listings.show` so their entries are credited on chain immediately at list time
/// (`decide.list-launch-and-use-to-own`, `coin.dev-buy`), allowing `RouteCoins.launch` to run in the same listing flow
/// without waiting for a first paid claim. Persists `PendingShow` before broadcast so a timeout or crash never lets
/// `delist_route` delete a route whose `show` transaction can still land, chunks large backlogs so no batch exceeds
/// `MAX_WRITE_GAS`, and continues showing unrelated ready listings even while one entry in the batch is still settling.
pub async fn show_listings(chain: &Chain, keys: &(dyn KeyStore + Sync), proven: &[crate::listing::Proven]) -> Result<Option<String>, String> {
    if proven.is_empty() {
        return Ok(None);
    }
    let d = chain.deployed()?;
    let read_p = ProviderBuilder::new().connect_http(url());
    let mut shown = Vec::new();
    let mut shown_entries = Vec::new();
    let mut pending_err: Option<String> = None;
    for pr in proven {
        let entry = pr.listing.entry();
        if let Err(e) = settle_pending_show(chain, entry).await {
            if pending_err.is_none() {
                pending_err = Some(e);
            }
            continue;
        }
        // Only skip `Listings.show` once the entry's credit is finalized (`SETTLED`): an unfinalized claim at `Latest`
        // can reorg out and would otherwise poison `SHOWN_LEAVES` until restart.
        let credited = LeanSettlement::new(d.settlement, &read_p).entry(entry).block(crate::rpc::SETTLED).call().await.map_err(|e| e.to_string())?;
        if credited.contributor != Address::ZERO {
            continue;
        }
        if let Ok(s) = pr.shown() {
            shown.push(s);
            shown_entries.push(entry);
        }
    }
    if shown.is_empty() {
        return match pending_err {
            Some(e) => Err(e),
            None => Ok(Some(String::new())),
        };
    }
    let p = as_signer(owner_signer(keys)?).await?;
    let ls = listings_of(&p, &d).await?;
    let at = ListingsDigest::new(ls, &p);
    let mut last_tx = String::new();
    for (chunk_shown, chunk_entries) in shown.chunks(MAX_SHOW_BATCH).zip(shown_entries.chunks(MAX_SHOW_BATCH)) {
        let call = at.show(chunk_shown.to_vec());
        call.call().await.map_err(|e| format!("showing the listing on chain: {e}"))?;
        let receipt = {
            use alloy::providers::WalletProvider as _;
            let _writing = crate::rpc::write_turn().await;
            let payer = call.provider.default_signer_address();
            let wallet = call.provider.wallet().clone();
            let pinned = call.provider.wallet().chain();
            let entries_for_hook = chunk_entries.to_vec();
            crate::rpc::send_write_notifying(&call, payer, &wallet, pinned, "showing the listing on chain", move |s, n, tx, raw| note_pending_shows(&entries_for_hook, s, n, tx, raw)).await
        };
        match receipt {
            Ok(r) => {
                clear_pending_shows(chunk_entries);
                if !r.status() {
                    return Err("showing the listing on chain was reverted".into());
                }
                last_tx = format!("{:#x}", r.transaction_hash);
            }
            // Once `on_signed` persisted `PendingShow` before broadcast, keep it on any error (even an ambiguous broadcast
            // error where the RPC may still have forwarded the signed bytes) so `settle_pending_show` resolves it from the chain.
            Err(e) => return Err(e),
        }
    }
    if let Some(e) = pending_err {
        return Err(e);
    }
    Ok(Some(last_tx))
}

/// Posts a listing root (R2.17, R2.19): anyone may, with no bond. Returns the transaction and the block the root is
/// first recorded in, which a root posted before keeps.
pub async fn post_root(chain: &Chain, keys: &(dyn KeyStore + Sync), root: FixedBytes<32>) -> Result<(String, u64), String> {
    let d = chain.deployed()?;
    let p = as_signer(owner_signer(keys)?).await?;
    let s = LeanSettlement::new(d.settlement, &p);
    let tx = send!(s.postRoot(root), "posting the listing root");
    let block = s.rootBlock(root).call().await.map_err(|e| e.to_string())?;
    Ok((tx, block))
}

/// The block a listing root was first posted in; zero when it never was.
pub async fn root_block(chain: &Chain, root: FixedBytes<32>) -> Result<u64, String> {
    let d = chain.deployed()?;
    let p = ProviderBuilder::new().connect_http(url());
    LeanSettlement::new(d.settlement, &p).rootBlock(root).call().await.map_err(|e| e.to_string())
}

// ---- where an entry's credit sits, and moving it (R2.17, R2.18), on `Listings` ----

/// Where the chain credits `entry`: the contributor, its listing's root's block and its leaf's place in that root. A zero
/// contributor is no credit yet.
pub async fn place_of(chain: &Chain, entry: FixedBytes<32>) -> Result<(Address, u64, u64), String> {
    let d = chain.deployed()?;
    let p = ProviderBuilder::new().connect_http(url());
    let ls = LeanSettlement::new(d.settlement, &p).listings().call().await.map_err(|e| e.to_string())?;
    let at = ListingsDigest::new(ls, &p).placeOf(entry).call().await.map_err(|e| e.to_string())?;
    Ok((at.contributor, at.rootBlock, at.leaf.to::<u64>()))
}

/// Moves a body's credit to `proven`, an earlier listing of it (`Listings.correctCredit`, R2.18; anyone may). `None`,
/// with nothing sent, when the chain wouldn't take it: the credit is final, or nothing is left to move.
pub async fn correct_credit(chain: &Chain, keys: &(dyn KeyStore + Sync), proven: &crate::listing::Proven) -> Result<Option<String>, String> {
    let d = chain.deployed()?;
    let p = as_signer(owner_signer(keys)?).await?;
    let ls = LeanSettlement::new(d.settlement, &p).listings().call().await.map_err(|e| e.to_string())?;
    let at = ListingsDigest::new(ls, &p);
    let call = at.correctCredit(proven.shown()?);
    if call.call().await.is_err() {
        return Ok(None);
    }
    Ok(Some(send!(call, "moving a credit to the earlier listing")))
}

#[cfg(test)]
pub(crate) fn note_pending_show_for_test(entry: FixedBytes<32>, signer: Address, nonce: u64, tx: FixedBytes<32>) {
    note_pending_shows(&[entry], signer, nonce, tx, &[0x02, 0xab]).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pending_show_blocks_until_cleared() {
        let _home = store::scratch_home("pending-show");
        let chain = Chain::default();
        let entry = FixedBytes::repeat_byte(0xab);
        let signer = Address::repeat_byte(0xcd);
        let tx = FixedBytes::repeat_byte(0xef);
        let other = FixedBytes::repeat_byte(0x12);
        assert!(settle_pending_show(&chain, entry).await.is_ok());
        // No pending shows file yet: noting a nonce or checking stuck shows is a no-op.
        note_pending_show_nonce(signer, 3, other).unwrap();
        assert_eq!(stuck_pending_show(signer, 3, store::now() + 1000, 60), None);
        note_pending_shows(&[entry], signer, 3, tx, &[0x02, 0xab]).unwrap();
        assert!(pending_shows_path().exists());
        let recorded_at = load_pending_shows().unwrap()[0].at;
        assert_eq!(stuck_pending_show(signer, 3, recorded_at + 10, 60), None, "fresh pending show is not stuck yet");
        assert_eq!(stuck_pending_show(signer, 3, recorded_at + 60, 60), Some(tx), "aged pending show at mined nonce is picked up by rpc::unstick");
        assert_eq!(stuck_pending_show(signer, 4, recorded_at + 60, 60), None);
        // Recording a replacement tx at the same (signer, nonce) deduplicates and ignores unrelated signers/nonces.
        note_pending_show_nonce(signer, 3, other).unwrap();
        note_pending_show_nonce(signer, 3, other).unwrap();
        note_pending_show_nonce(signer, 3, tx).unwrap();
        note_pending_show_nonce(signer, 4, FixedBytes::repeat_byte(0x34)).unwrap();
        let kept = load_pending_shows().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].others, vec![format!("{other:#x}")]);
        assert!(settle_pending_show(&chain, entry).await.is_err(), "pending show blocks delist while unsettled");
        let release_key = format!("listing-show {entry:#x}");
        assert!(pending_show_by_key(&release_key).is_some());
        assert_eq!(release_pending_show_by_key("deposit").unwrap(), None);
        assert!(release_pending_show_by_key("listing-show not-hex").is_err());
        assert!(release_pending_show_by_key(&release_key).unwrap().is_some(), "owner release clears pending show");
        assert!(release_pending_show_by_key(&release_key).is_err(), "releasing absent show errors");
        assert!(settle_pending_show(&chain, entry).await.is_ok(), "released show allows delist");
    }
}
