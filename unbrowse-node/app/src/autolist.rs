//! Sharing the routes the node learns, by itself, with the owner able to say no (`share_routes`, a route's own
//! `share`). Listing writes nothing to the chain (R2.15): a listing is signed and spread, under a root this node posts
//! or the reserve's poster posts for it (R2.20). In the default mode (`used`) a route is listed once the
//! node's agents have shown they keep using it, the most used first, and in every mode the node lists a few routes a
//! pass and a bounded number a day.
//!
//! A route is listed only when all of these hold:
//! - it has run successfully through this node: a recording that never worked is never published;
//! - in `used` mode it has earned it ([`earned`]): passed on [`DAYS_EARNED`] different days, or [`RUNS_EARNED`] times;
//! - nothing the owner said keeps it off: the mode isn't `off`, its own `share` isn't `false`, no host it reaches is
//!   excluded, and it isn't one they delisted before (a delisted route comes back only when they share it again);
//! - the node is on the peer network: routes learned while off the network stay local only while off it, and backfill
//!   automatically once network and sharing are turned on (`decide.delist-on-failure-and-backfill-listing`);
//! - its most recent real call did not fail (`consecutive_failures == 0`): a live listed route that fails a real call
//!   is automatically delisted and stays held off until it passes again;
//! - the owner has been shown which routes the node will share, before its first listing (`share_status`, R2.8);
//! - it can be shared at all: not another contributor's body, and its body carries nothing of the session (a route
//!   learned from the owner's own browsing is shared as its recipe, with placeholders, spec §72.1) (`recipe::of_route` refuses one that would, and that refusal stands);
//! - the node can list: its key is unlocked, it is on the peer network, Settlement is deployed on its chain, and its
//!   key can pay a root's gas, unless it sends its leaves to the reserve's poster, when it needs none (spec §76 item
//!   2). When it can't pay, it says so once and waits; the funds arriving resume it.
//!
//! Turning sharing off delists nothing: what is listed stays until the owner delists it (`delist_route`, one route;
//! `delist_all`, every one).

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::store::{self, Route, Settings, ShareMode};
use crate::{chain, recipe, Node};
use crate::sync::Locked;

/// In `used` mode, a route that passed on this many different days has earned a listing.
pub const DAYS_EARNED: u32 = 3;
/// Or one that passed this many times, whatever the days.
pub const RUNS_EARNED: u64 = 5;
/// Routes listed at most in one pass of the background loop (once a minute): a first run with many routes waiting
/// spreads its writes out.
pub const PER_TICK: usize = 2;
/// How long a route whose listing failed (not for gas) waits before it is tried again.
const RETRY_AFTER: u64 = 3_600;

/// Wakes the background listing and coin-launch pass immediately when network/sharing turns on, a failed route
/// recovers, or wallet funds arrive (`decide.delist-on-failure-and-backfill-listing`). Uses `notify_one` so a wake
/// sent mid-pass stores a permit for the end of the pass.
pub static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Why a route isn't listed (yet), as the owner is shown it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Waiting {
    /// Listed and live.
    Listed,
    /// Signed and kept, under no posted root yet, so nobody can check it and it isn't spread (R2.19). `poster` is whether
    /// a reserve's poster will post that root; with none, the node's own next pass does, and needs gas to.
    Unspread { poster: bool },
    /// Listed under the owner's wallet's identity, and waiting for the wallet to sign it (`listings_to_sign`): this node
    /// doesn't hold the wallet's key, and no other key signs for it (R1.12, issue #184).
    Unsigned,
    /// It stays local while the node is off the network; once network and sharing turn on it backfills automatically (`decide.delist-on-failure-and-backfill-listing`).
    Local { signed_in: bool },
    /// It will be listed once the owner has seen which routes the node shares (`share_status`).
    Preview,
    /// Sharing is off.
    Off,
    /// The owner keeps this route off the network, or delisted it before.
    OptedOut,
    /// It reaches a site the owner excluded.
    Excluded { host: String },
    /// It can't be shared: what `recipe` or the record says.
    NotShareable { reason: String },
    /// It hasn't run successfully through this node yet.
    NotRunYet,
    /// In `used` mode, it hasn't been used enough yet.
    BelowThreshold { days: u32, runs: u64, days_needed: u32, runs_needed: u64 },
    /// It will be listed: in this many passes, at most, if nothing else stops it.
    Queued,
    /// Today's listings are spent; it waits for tomorrow.
    CapReached { per_day: u32 },
    /// The node can't list now; why.
    Blocked { reason: Blocked },
    /// The last try failed; it is tried again later.
    Failed { error: String },
}

/// What keeps the node from listing anything right now.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocked {
    Locked,
    NetworkOff,
    NoSettlement { error: String },
    NoGas { have: f64, need: f64, message: String },
}

/// Whether a route has been used enough to earn a listing in `used` mode.
pub fn earned(route: &Route) -> bool {
    route.stats.pass_days >= DAYS_EARNED || route.stats.passed >= RUNS_EARNED
}

/// How much a route is used, to list the most used first: runs that passed, then days, then the latest.
fn usage(r: &Route) -> (u64, u32, u64) {
    (r.stats.passed, r.stats.pass_days, r.stats.last_at.unwrap_or(0))
}

/// How long after the node told the owner which routes it will share (in its activity log and output) the first
/// listing goes ahead when the owner hasn't looked: a node run from a shell alone is never stuck waiting.
pub const PREVIEW_GRACE_SECS: u64 = 86_400;

/// Whether the owner has been shown what the node shares: they looked (`share_status`), or were told a day ago.
pub fn preview_done(s: &Settings, now: u64) -> bool {
    s.share_previewed || s.share_preview_told.is_some_and(|t| now >= t + PREVIEW_GRACE_SECS)
}

/// What the owner is told once, before the first payout from a listed route (R1.35): earning needs nothing up front,
/// and a route's share is paid whole until its coin is launched (`coin.split`).
pub const EARNING_NOTE: &str = "Earning needs nothing up front: a route's share of each paid use is yours in USDC, paid whole, until the route's coin is launched; from then on it pays whoever stakes the coin.";

/// The routes as this deployment lists them. A listing is signed under one deployment, and its book is that
/// deployment's (`listing::load_book`): a route listed under contracts the network has since deployed again isn't
/// listed under these, so it reads as not listed and lists afresh. Without this, every route a node listed before a
/// redeploy read as listed and shared, and none was ever listed under the new contracts, so no other node found them.
/// A route the owner delisted stays delisted.
/// The route's listing marker on the active deployment: drops a stale `live: true` marker whose entry is not in this
/// deployment's book so redeploy backfill and abort rollback both treat it as unlisted instead of turning a paused
/// backfill into a permanent `Waiting::OptedOut` manual delist (`decide.delist-on-failure-and-backfill-listing`).
pub fn listing_here(r: &Route, book: &crate::listing::Book) -> Option<crate::store::Listing> {
    let l = r.listing.as_ref()?;
    let elsewhere = l.live && l.entry_id.parse::<alloy::primitives::FixedBytes<32>>().map_or(true, |e| !book.holds(e));
    (!elsewhere).then(|| l.clone())
}

pub fn listed_here(mut routes: Vec<Route>, book: &crate::listing::Book) -> Vec<Route> {
    for r in &mut routes {
        r.listing = listing_here(r, book);
    }
    routes
}

/// Where each route stands, and the routes that may be listed, most used first. `since` is when the owner signed in,
/// `None` before they have. Nothing here reads the chain: what the owner said, what the route is, and how it has been
/// used.
pub fn plan(routes: &[Route], s: &Settings, since: Option<u64>) -> (Vec<String>, HashMap<String, Waiting>) {
    let mut standing = HashMap::new();
    let mut ready: Vec<&Route> = Vec::new();
    for r in routes {
        let w = match (&r.listing, r.share) {
            (Some(l), _) if l.live => Some(Waiting::Listed),
            _ if r.local_since(since) => Some(Waiting::Local { signed_in: since.is_some() }),
            _ if r.fetched.is_some() => Some(Waiting::NotShareable { reason: "its body is another contributor's listing".into() }),
            (_, Some(false)) => Some(Waiting::OptedOut),
            // Delisted manually before and never shared again since: the owner's delist stands.
            // Auto-delisted on failure (`auto_delisted_failure`) stays eligible once it passes again (`decide.delist-on-failure-and-backfill-listing`).
            (Some(_), None) if !r.auto_delisted_failure => Some(Waiting::OptedOut),
            _ if s.share_routes == ShareMode::Off && r.share != Some(true) => Some(Waiting::Off),
            _ if r.stats.consecutive_failures > 0 => Some(Waiting::Failed {
                error: r.stats.last_error.clone().unwrap_or_else(|| "the last call failed; it will list again once it passes".into()),
            }),
            _ => None,
        };
        let w = w.or_else(|| store::excluded_host(r, &s.excluded).map(|host| Waiting::Excluded { host }));
        let w = w.or_else(|| recipe::of_route(r).err().map(|reason| Waiting::NotShareable { reason }));
        let w = w.or_else(|| (r.stats.passed == 0).then_some(Waiting::NotRunYet));
        // A route the owner shared by hand needn't earn it; in `all` mode none must.
        // A route already live before failure auto-delist (`auto_delisted_failure`, including one manually listed
        // below `RUNS_EARNED`) restores on its very next passing call without re-earning threshold or preview hold
        // (`decide.delist-on-failure-and-backfill-listing`).
        let must_earn = s.share_routes == ShareMode::Used && r.share != Some(true) && !r.auto_delisted_failure;
        let w = w.or_else(|| {
            (must_earn && !earned(r)).then_some(Waiting::BelowThreshold {
                days: r.stats.pass_days,
                runs: r.stats.passed,
                days_needed: DAYS_EARNED,
                runs_needed: RUNS_EARNED,
            })
        });
        // A route the owner explicitly shared (`share == Some(true)`) or recovering from failure auto-delist needs no
        // global preview hold; unrelated default routes still wait on the batch preview (`Waiting::Preview`).
        let w = w.or_else(|| (r.share != Some(true) && !r.auto_delisted_failure && !preview_done(s, store::now())).then_some(Waiting::Preview));
        match w {
            Some(w) => {
                standing.insert(r.id.clone(), w);
            }
            None => {
                ready.push(r);
                standing.insert(r.id.clone(), Waiting::Queued);
            }
        }
    }
    ready.sort_by(|a, b| usage(b).cmp(&usage(a)).then_with(|| a.id.cmp(&b.id)));
    (ready.into_iter().map(|r| r.id.clone()).collect(), standing)
}

/// Today's count once a listing counted before its write failed with `error`. A failure that may have landed stays
/// counted, so the cap holds however a write ended (including a mid-publish route failure detected after `publish`
/// may already have sent on chain). One the node stopped itself before sending anything (gas, listing budget, or a
/// failing route refused before publish) spent nothing on chain and is uncounted.
fn counted_after_failure(listed: u32, error: &str) -> u32 {
    if chain::stopped_for_gas(error)
        || crate::listing_budget::stopped_for_budget(error)
        || error.starts_with(crate::LIST_REFUSED_FAILING_PREFIX)
        || error.starts_with(crate::LIST_REFUSED_OPTED_OUT_PREFIX)
    {
        listed.saturating_sub(1)
    } else {
        listed
    }
}

/// How many routes the node listed by itself today, kept across restarts so a restart never resets the day's cap.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Today {
    pub day: u64,
    pub listed: u32,
}

impl Today {
    fn on(mut self, day: u64) -> Self {
        if self.day != day {
            self = Today { day, listed: 0 };
        }
        self
    }
}

fn today_path() -> std::path::PathBuf {
    store::home().join("autolist.json")
}

/// Today's count, strictly: a count that is there and can't be read is an error, never a fresh day, which would list
/// the day's cap again.
fn today() -> Result<Today, String> {
    Ok(store::read_json_strict::<Today>(&today_path(), &unbrowse_files::AUTOLIST)?.on(store::now() / 86_400))
}

/// Which of the ready routes this pass lists when none are failure recoveries: at most [`PER_TICK`], and when a daily
/// cap is set, no more than today leaves under it. When `per_day` is `None` (the default), there is no daily cap.
#[cfg(test)]
pub fn this_pass(ready: &[String], per_day: Option<u32>, listed_today: u32) -> Vec<String> {
    this_pass_entries(ready, &std::collections::HashSet::new(), per_day, listed_today).into_iter().map(|(id, _)| id).collect()
}

/// Which of `ready` this pass lists, pairing each route ID with whether it is recovering from a failure auto-delist
/// (`auto_delisted_failure`). Restoring an already-shared listing after a passing call does not consume the owner's
/// `per_day` new-listing cap (`decide.delist-on-failure-and-backfill-listing`), while still respecting [`PER_TICK`].
fn this_pass_entries(
    ready: &[String],
    recovering: &std::collections::HashSet<String>,
    per_day: Option<u32>,
    listed_today: u32,
) -> Vec<(String, bool)> {
    let mut new_room = per_day.map(|cap| cap.saturating_sub(listed_today) as usize);
    let mut out = Vec::with_capacity(PER_TICK);
    for id in ready {
        if out.len() >= PER_TICK {
            break;
        }
        if recovering.contains(id) {
            out.push((id.clone(), true));
        } else if new_room.is_none_or(|r| r > 0) {
            if let Some(r) = new_room.as_mut() {
                *r -= 1;
            }
            out.push((id.clone(), false));
        }
    }
    out
}

/// Whether automatic listing is currently blocked waiting for gas/funds (`Blocked::NoGas` or a gas-stopped route).
pub fn blocked_on_gas() -> bool {
    let st = state();
    matches!(st.blocked, Some(Blocked::NoGas { .. }))
        || st.failed.values().any(|(at, e)| *at == 0 && chain::stopped_for_gas(e))
}

/// What the loop knows between passes: why it last stopped, whether it said so, and the routes whose listing failed.
#[derive(Default)]
struct State {
    blocked: Option<Blocked>,
    said: bool,
    failed: std::collections::BTreeMap<String, (u64, String)>,
    budget_day: Option<u64>,
}

static STATE: Mutex<State> = Mutex::new(State {
    blocked: None,
    said: false,
    failed: std::collections::BTreeMap::new(),
    budget_day: None,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.locked()
}

/// What keeps the node from listing now, if anything: asked before any write, so a node that can't pay sends nothing.
async fn blocked(node: &Node) -> Option<Blocked> {
    if !node.unlocked() {
        return Some(Blocked::Locked);
    }
    if !crate::network_on() {
        return Some(Blocked::NetworkOff);
    }
    if let Err(error) = node.chain.deployed() {
        return Some(Blocked::NoSettlement { error });
    }
    // A node that sends its leaves to the reserve's poster lists with no gas at all.
    if crate::reserve::endpoint().is_some() {
        return None;
    }
    // Money is never required to list routes (`decide.listing-budget-opt-in`): when this node can sign listings
    // without an ERC-8004 registration write (devnet, linked wallet, or already-registered identity), never block
    // listing for gas.
    let keys = node.key().ok()?;
    if crate::listing::has_free_identity(&node.chain, keys).await {
        return None;
    }
    match chain::gas_short(keys).await {
        Ok(Some(g)) => Some(Blocked::NoGas { have: g.have, need: g.need, message: g.why }),
        // A chain that didn't answer: this pass lists nothing, the next asks again.
        Err(error) => Some(Blocked::NoSettlement { error }),
        Ok(None) => None,
    }
}

/// One pass of the background loop: lists the routes this pass may, most used first. What it listed.
pub async fn tick(node: &std::sync::Arc<Node>) -> Vec<String> {
    // A listing stands only while its route would be listed today: one that wouldn't is withdrawn first.
    withdraw_refused(node).await;
    // A live listing of ours whose last real call failed is withdrawn so peers never pay for a broken route
    // (`decide.delist-on-failure-and-backfill-listing`).
    withdraw_failed(node).await;
    // One whose site opted out for Unbrowse since is served and announced no more, with nothing sent to the chain.
    opted_out(node).await;
    let s = store::load_settings();
    let routes = listed_here(store::load_routes(), &crate::listing::load_book(&node.chain));
    let (ready, standing) = plan(&routes, &s, signed_in_since());
    tell_preview(&s, &standing);
    let now = store::now();
    let utc_day = now / 86_400;
    let ready: Vec<String> = {
        let mut st = state();
        if st.budget_day.is_some_and(|d| d != utc_day) {
            st.failed.retain(|_, (_, err)| !crate::listing_budget::stopped_for_budget(err));
        }
        st.budget_day = Some(utc_day);
        ready.into_iter().filter(|id| st.failed.get(id).is_none_or(|(at, _)| now >= at + RETRY_AFTER)).collect()
    };
    if ready.is_empty() {
        return Vec::new();
    }
    // A route whose site opted out for Unbrowse (R4.32) isn't listed, and spends nothing of the day's count.
    let (ready, skipped) = {
        let routes = routes.clone();
        tokio::task::spawn_blocking(move || not_opted_out(ready, &routes, crate::optout::refuses)).await.unwrap_or_default()
    };
    for (id, why) in skipped {
        if let Some(r) = routes.iter().find(|r| r.id == id).filter(|_| tell_once(&OPTED_OUT_TOLD, &id)) {
            store::log_activity(&store::Activity {
                at: store::now(),
                who: "Node".into(),
                site: r.site.clone(),
                what: format!("Didn't list {}: the site opted out of Unbrowse", r.what),
                kind: "list".into(),
                result: "refused".into(),
                ms: None,
                unb: None,
                tx: None,
                note: Some(why),
            });
            node.events.emit("activity", ());
        }
    }
    if ready.is_empty() {
        return Vec::new();
    }
    let why = blocked(node).await;
    {
        let mut st = state();
        if why != st.blocked {
            st.said = false;
        }
        st.blocked = why.clone();
        if let Some(b) = &why {
            if !st.said {
                st.said = true;
                drop(st);
                eprintln!("sharing: {} route{} waiting to be listed: {}", ready.len(), if ready.len() == 1 { "" } else { "s" }, said(b));
                node.events.emit("activity", ());
            }
            return Vec::new();
        }
    }
    let mut day = match today() {
        Ok(day) => day,
        Err(e) => {
            store::tell_once(&today_path(), &format!("sharing: nothing is listed by itself until today's count reads: {e}"));
            return Vec::new();
        }
    };
    let recovering: std::collections::HashSet<String> = routes.iter().filter(|r| r.auto_delisted_failure).map(|r| r.id.clone()).collect();
    let mut listed = Vec::new();
    for (id, is_recovery) in this_pass_entries(&ready, &recovering, s.list_per_day(), day.listed) {
        // Re-check disk before consuming today's cap or publishing using the same `listed_here` + `plan` readers:
        // a call may have failed, or the owner may have manually delisted/opted out this route, excluded its host,
        // or turned sharing/network off while an earlier route in this pass was running, while stale live markers
        // from a previous deployment still clear cleanly (`decide.delist-on-failure-and-backfill-listing`).
        let Some(current) = store::load_route(&id) else {
            continue;
        };
        let checked = listed_here(vec![current], &crate::listing::load_book(&node.chain));
        let s_now = store::load_settings();
        let since_now = crate::link::on_network(node);
        let (still_ready, _) = plan(&checked, &s_now, since_now);
        if still_ready.is_empty() || (is_recovery && !checked[0].auto_delisted_failure) {
            continue;
        }
        // New listings are counted before the write so a write that lands but answers an error still counts against
        // today's cap. Failure-recovery relists restore an already-shared listing and do not consume `list_per_day`.
        if !is_recovery {
            day.listed += 1;
            if let Err(e) = store::write_json(&today_path(), &unbrowse_files::AUTOLIST, &day) {
                store::tell_once(&today_path(), &format!("sharing: nothing more is listed by itself until today's count can be kept: {e}"));
                break;
            }
        }
        match crate::list_route_auto(node, id.clone()).await {
            Ok(_) => {
                state().failed.remove(&id);
                listed.push(id);
            }
            Err(e) => {
                let gas = chain::stopped_for_gas(&e);
                let route_skipped = e.starts_with(crate::LIST_REFUSED_FAILING_PREFIX)
                    || e.starts_with(crate::LIST_REFUSED_MID_PUBLISH_PREFIX)
                    || e.starts_with(crate::LIST_REFUSED_OPTED_OUT_PREFIX)
                    || e.starts_with(crate::LIST_REFUSED_MID_PUBLISH_OPTED_OUT_PREFIX)
                    || e.starts_with(crate::LIST_REFUSED_RECIPE_CHANGED_PREFIX);
                eprintln!("sharing: listing {id}: {e}");
                if !route_skipped {
                    // Gas stops break out of the pass immediately (`0` retries once funds arrive); budget-blocked
                    // relists get a normal `RETRY_AFTER` backoff so lower-ranked free-list routes are never starved,
                    // while `retry_now()` and UTC day rollover clear them immediately.
                    state().failed.insert(id, (if gas { 0 } else { now }, e.clone()));
                }
                if !is_recovery {
                    let listed_after = counted_after_failure(day.listed, &e);
                    if listed_after != day.listed {
                        day.listed = listed_after;
                        if let Err(e) = store::write_json(&today_path(), &unbrowse_files::AUTOLIST, &day) {
                            store::tell_once(&today_path(), &format!("sharing: today's count wasn't corrected: {e}"));
                        }
                    }
                }
                // Out of gas part way: the rest wait for the funds, the most used still first.
                if gas {
                    break;
                }
            }
        }
    }
    if !listed.is_empty() {
        node.events.emit("activity", ());
    }
    listed
}

fn said(b: &Blocked) -> String {
    match b {
        Blocked::Locked => "the node's key isn't unlocked yet".into(),
        Blocked::NetworkOff if crate::terms::standing(&store::load_settings()) == crate::terms::Standing::TermsDue => crate::terms::due(),
        Blocked::NetworkOff => "the node is off the peer network (`unbrowse-node network on` joins)".into(),
        Blocked::NoSettlement { error } => format!("Settlement can't be used: {error}"),
        Blocked::NoGas { message, .. } => format!("{message}; a node that only earns needs a few cents of USDC once, for its identity"),
    }
}

/// Wakes the loop's waits when something they wait on may have changed (start funds, budget, or settings).
pub fn retry_now() {
    let mut st = state();
    st.blocked = None;
    st.said = false;
    st.failed.retain(|_, (at, err)| *at != 0 && !crate::listing_budget::stopped_for_budget(err));
}

/// Clears retry backoff and wakes the background listing + coin-launch pass immediately
/// (`decide.delist-on-failure-and-backfill-listing`).
pub fn wake() {
    retry_now();
    WAKE.notify_one();
}

/// Wakes background backfill when a route previously auto-delisted for failure passes again.
pub(crate) fn note_recovered(recovered: bool) {
    if recovered {
        wake();
    }
}

/// What the owner is shown: the mode, today's count against the cap, what stops listing now, and each route's
/// standing.
#[derive(Serialize)]
pub struct View {
    pub mode: ShareMode,
    /// Optional daily listing cap (`None` when uncapped, the default while sharing is on; `Some(0)` when off).
    pub per_day: Option<u32>,
    pub listed_today: u32,
    /// Optional daily USDC budget for route-listing spend (dev-buy + listing gas); `None` when unlimited (default).
    pub listing_budget_usdc_per_day: Option<f64>,
    /// Total USDC spent on route listings today (dev-buy + listing gas).
    pub listing_spent_today_usdc: f64,
    pub blocked: Option<Blocked>,
    pub routes: Vec<RouteView>,
}

#[derive(Serialize)]
pub struct RouteView {
    pub id: String,
    pub site: String,
    pub what: String,
    pub share: Option<bool>,
    pub passed: u64,
    pub days: u32,
    #[serde(flatten)]
    pub standing: Waiting,
}

/// When this node went on the network, if it has (`link::on_network_since`), falling back to `terms::standing`
/// when no running daemon has populated `link::NODE` yet (for example `unbrowse-node share` from a shell).
fn signed_in_since() -> Option<u64> {
    crate::link::joined_since().or_else(|| (crate::terms::standing(&store::load_settings()) == crate::terms::Standing::Joins).then_some(0))
}

/// Tells the owner once, in the activity log and the node's output, which routes it will share, when some are waiting
/// on the preview and the owner hasn't looked: listing goes ahead `PREVIEW_GRACE_SECS` later unless they keep them
/// private (R2.8, R2.14a).
fn tell_preview(s: &Settings, standing: &HashMap<String, Waiting>) {
    if s.share_previewed || s.share_preview_told.is_some() {
        return;
    }
    let mut waiting: Vec<&String> = standing.iter().filter(|(_, w)| **w == Waiting::Preview).map(|(id, _)| id).collect();
    if waiting.is_empty() {
        return;
    }
    waiting.sort();
    let list = waiting.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    let note = format!("These routes will be shared in a day: {list}. `unbrowse-node share route <id> off`, or My routes in the window, keeps one private; `unbrowse-node share` shows them all.");
    eprintln!("sharing: {note}");
    store::log_activity(&store::Activity {
        at: store::now(),
        who: "Node".into(),
        site: String::new(),
        what: "Routes it will share".into(),
        kind: "share".into(),
        result: "waiting".into(),
        ms: None,
        unb: None,
        tx: None,
        note: Some(note),
    });
    let _held = store::settings_held();
    let mut s = store::load_settings();
    s.share_preview_told = Some(store::now());
    let _ = store::save_settings(&s);
}

/// The owner has looked at which routes the node will share and said go (`share_approve`): the first listing needn't
/// wait out the day it told them (R2.8). Only a press of theirs comes here, never a window reading `share_status`.
pub fn previewed() {
    let _held = store::settings_held();
    let mut s = store::load_settings();
    if !s.share_previewed {
        s.share_previewed = true;
        let _ = store::save_settings(&s);
        wake();
    }
}

pub fn view() -> View {
    view_of(store::load_routes())
}

/// `view` as the running node sees it: routes listed under another deployment read as not listed (`listed_here`).
pub fn view_on(chain: &chain::Chain) -> View {
    let book = crate::listing::load_book(chain);
    let mut v = view_of(listed_here(store::load_routes(), &book));
    unspread(&mut v, &book, crate::reserve::endpoint().is_some());
    v
}

/// A route marked listed whose latest listing has no posted root reads as what it is: nobody else can see it yet,
/// because the owner's wallet hasn't signed it or because no root holds it.
fn unspread(v: &mut View, book: &crate::listing::Book, poster: bool) {
    for r in v.routes.iter_mut().filter(|r| r.standing == Waiting::Listed) {
        match book.latest(&r.id) {
            Some(k) if !k.signed() => r.standing = Waiting::Unsigned,
            Some(k) if k.root.is_none() => r.standing = Waiting::Unspread { poster },
            _ => {}
        }
    }
}

fn view_of(routes: Vec<Route>) -> View {
    let s = store::load_settings();
    let (ready, mut standing) = plan(&routes, &s, signed_in_since());
    let st = state();
    // What the window shows; the pass that lists refuses an unreadable count (`today`).
    let day = today().unwrap_or_default();
    let per_day = s.list_per_day();
    // Those an explicit daily cap leaves for later, and those a stop holds back, are said so. Routes recovering from
    // a failure auto-delist (`auto_delisted_failure`) restore an already-shared listing without consuming `per_day`.
    let recovering: std::collections::HashSet<&str> = routes.iter().filter(|r| r.auto_delisted_failure).map(|r| r.id.as_str()).collect();
    let room = per_day.map(|cap| cap.saturating_sub(day.listed) as usize);
    let mut new_queued = 0usize;
    for id in &ready {
        let is_recovery = recovering.contains(id.as_str());
        let w = if let Some((_, e)) = st.failed.get(id) {
            Waiting::Failed { error: e.clone() }
        } else if let Some(b) = &st.blocked {
            Waiting::Blocked { reason: b.clone() }
        } else if let Some(cap) = per_day.filter(|_| !is_recovery && room.is_some_and(|r| new_queued >= r)) {
            Waiting::CapReached { per_day: cap }
        } else {
            if !is_recovery {
                new_queued += 1;
            }
            Waiting::Queued
        };
        standing.insert(id.clone(), w);
    }
    let routes = routes
        .into_iter()
        .map(|r| RouteView {
            standing: standing.remove(&r.id).unwrap_or(Waiting::NotRunYet),
            id: r.id,
            site: r.site,
            what: r.what,
            share: r.share,
            passed: r.stats.passed,
            days: r.stats.pass_days,
        })
        .collect();
    View {
        mode: s.share_routes,
        per_day,
        listed_today: day.listed,
        listing_budget_usdc_per_day: s.listing_budget(),
        listing_spent_today_usdc: crate::listing_budget::spent_today_usdc(),
        blocked: st.blocked.clone(),
        routes,
    }
}

/// The owner's say on one route (R2.14a): on shares it (even one they delisted before, and in `used` mode before it
/// has earned it), off keeps it off the network from now on. Turning sharing off delists nothing: a listing already
/// made stays listed until the owner signs its withdrawal (`delist_route`, R2.16).
pub async fn share_route(node: &std::sync::Arc<Node>, id: String, on: bool) -> Result<Route, String> {
    let _book = crate::listing::lock_book().await;
    let route = store::update_route(&id, |r| {
        r.share = Some(on);
        if !on {
            r.auto_delisted_failure = false;
        }
    })?
    .ok_or("no such route")?;
    state().failed.remove(&route.id);
    if on {
        // Scoped to this route alone (`plan` bypasses `Waiting::Preview` for `share == Some(true)`): do NOT flip the
        // global `share_previewed` flag, which would release unrelated default routes from preview hold.
        wake();
    }
    drop(_book);
    node.events.emit("activity", ());
    Ok(route)
}

/// Single reader deciding whether a completed call on `route` should trigger automatic delisting
/// (`decide.delist-on-failure-and-backfill-listing`): only for this node's own live listed route when a real call
/// failed (`!ok && !possible_commit && refused.is_none()`) or drifted into a fresh replacement route (`learned_again`).
pub(crate) fn auto_delist_reason(route: &Route, res: &crate::run::CallResult) -> Option<String> {
    if route.fetched.is_some() || !route.listing.as_ref().is_some_and(|l| l.live) {
        return None;
    }
    if !res.ok && !res.possible_commit && res.refused.is_none() && !res.failure_stands {
        return Some(res.error.clone().unwrap_or_else(|| "the last call failed".into()));
    }
    res.learned_again.as_ref().map(|a| format!("the site drifted and the route was learned again as {a}"))
}

/// Spawns background automatic delisting for one of this node's own live listed routes when `auto_delist_reason` fires.
/// Shared by both agent (`api/call.rs`) and owner (`main.rs::call_route`) call paths.
pub(crate) fn spawn_delist_failed(node: &std::sync::Arc<Node>, route: &Route, res: &crate::run::CallResult) -> bool {
    let Some(why) = auto_delist_reason(route, res) else {
        return false;
    };
    let (node, id, passed_before) = (node.clone(), route.id.clone(), route.stats.passed);
    tokio::spawn(async move {
        let _ = delist_failed(&node, id, Some(why), Some(passed_before), false).await;
    });
    true
}

/// The node's own live listings whose last real call failed (`consecutive_failures > 0`), each with the error
/// recorded (`decide.delist-on-failure-and-backfill-listing`).
pub fn failed_live(routes: &[Route]) -> Vec<(String, String)> {
    routes
        .iter()
        .filter(|r| r.listing.as_ref().is_some_and(|l| l.live) && r.fetched.is_none() && r.stats.consecutive_failures > 0)
        .map(|r| (r.id.clone(), r.stats.last_error.clone().unwrap_or_else(|| "the last call failed".into())))
        .collect()
}

static FAILED_WITHDRAWAL_TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Clears the once-per-failure activity notice flag once a route is listed again.
pub fn clear_failure_withdrawal_told(route_id: &str) {
    let mut told = FAILED_WITHDRAWAL_TOLD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    told.retain(|t| t != route_id);
}

/// Automatically delists one of this node's own live routes after a real call failure (`!ok && !possible_commit`),
/// leaving `r.share` untouched and setting `auto_delisted_failure = true` so the route stays eligible to re-list once
/// repaired and passing again (`decide.delist-on-failure-and-backfill-listing`). Launched route coins stay `Trading`
/// (`coin.no-expiry`).
async fn delist_failed(
    node: &std::sync::Arc<Node>,
    id: String,
    why: Option<String>,
    expected_passed: Option<u64>,
    require_failing: bool,
) -> Result<Route, String> {
    let mut proceed = false;
    let mut reason_from_route = None;
    let mut site = String::new();
    let mut what = String::new();
    // Atomically verify under the route store lock that this route is still live and has not recovered via a passing
    // call since the withdrawal was scheduled or snapshotted (`withdraw_failed` / `spawn_delist_failed`), then persist
    // the failure marker before delisting even if the background `run::record` thread has not flushed yet.
    let route = store::update_route(&id, |cur| {
        if cur.fetched.is_some() || !cur.listing.as_ref().is_some_and(|l| l.live) {
            return;
        }
        let recovered = (require_failing && cur.stats.consecutive_failures == 0)
            || expected_passed.is_some_and(|p| cur.stats.passed > p && cur.stats.consecutive_failures == 0);
        if recovered {
            return;
        }
        if cur.stats.consecutive_failures == 0 {
            cur.stats.consecutive_failures = 1;
        }
        if cur.stats.last_error.is_none() {
            cur.stats.last_error = why.clone();
        }
        reason_from_route = cur.stats.last_error.clone();
        site = cur.site.clone();
        what = cur.what.clone();
        proceed = true;
    })?
    .ok_or("no such route")?;
    if !proceed {
        return Ok(route);
    }
    let reason = why.or(reason_from_route).unwrap_or_else(|| "the last call failed".into());
    let done = crate::delist_route_for(node, id.clone(), false).await;
    // If a passing call arrived while waiting for `_book`, `delist_route_for` aborted cleanly leaving the route live.
    if done.as_ref().is_ok_and(|r| r.listing.as_ref().is_some_and(|l| l.live)) {
        return done;
    }
    if tell_once(&FAILED_WITHDRAWAL_TOLD, &id) {
        store::log_activity(&store::Activity {
            at: store::now(),
            who: "Node".into(),
            site,
            what: format!("Delisted {what}: the route failed when called ({reason}); it will list again once it passes"),
            kind: "list".into(),
            result: if done.is_ok() { "done".into() } else { "waiting".into() },
            ms: None,
            unb: None,
            tx: None,
            note: done.as_ref().err().cloned(),
        });
        node.events.emit("activity", ());
    }
    done
}

/// Safety-net pass in `autolist::tick`: delists any live own route still marked failing (`consecutive_failures > 0`),
/// covering crashes, RPC hiccups, or failures recorded before an immediate background delist completed.
pub async fn withdraw_failed(node: &std::sync::Arc<Node>) -> Vec<String> {
    let routes = store::load_routes();
    let mut withdrawn = Vec::new();
    for (id, why) in failed_live(&routes) {
        if let Ok(r) = delist_failed(node, id.clone(), Some(why), None, true).await {
            if !r.listing.as_ref().is_some_and(|l| l.live) {
                withdrawn.push(id);
            }
        }
    }
    withdrawn
}

/// The node's own live listings whose route would not be listed today (`share::listed_today`), each with why: one made
/// under an older reader of its walk, or by a build from before a guard existed, fails the check every new listing
/// crosses (`recipe::of_route`).
pub fn no_longer_listed(routes: &[Route]) -> Vec<(String, String)> {
    routes
        .iter()
        .filter(|r| r.listing.as_ref().is_some_and(|l| l.live) && r.fetched.is_none())
        .filter_map(|r| recipe::of_route(r).err().map(|why| (r.id.clone(), why)))
        .collect()
}

/// Withdraws each of the node's own listings whose route would not be listed today ([`no_longer_listed`]), by the
/// node's one delist path (`delist_route`: on the chain when the node's key may, the owner's wallet's transaction
/// handed to them when only it may, and the route kept off the network until the owner shares it again). The route is
/// served, spread and announced no more from the moment it fails the check (`share::listed_today`), before its
/// withdrawal lands. The owner is told once in the activity log, by route, why and what brings it back: walking the
/// page again. A withdrawal that couldn't be made yet is tried again on the next pass, and said no more. What was
/// withdrawn.
pub async fn withdraw_refused(node: &std::sync::Arc<Node>) -> Vec<String> {
    let routes = store::load_routes();
    let mut withdrawn = Vec::new();
    for (id, why) in no_longer_listed(&routes) {
        let Some(r) = routes.iter().find(|r| r.id == id) else { continue };
        let done = crate::delist_route(node, id.clone()).await;
        if tell_withdrawal_once(&id) {
            store::log_activity(&store::Activity {
                at: store::now(),
                who: "Node".into(),
                site: r.site.clone(),
                what: format!("Withdrew the listing of {}: it would not be listed today ({why}). Walk the page again, then share the route again", r.what),
                kind: "list".into(),
                result: if done.is_ok() { "done".into() } else { "waiting".into() },
                ms: None,
                unb: None,
                tx: None,
                note: done.as_ref().err().cloned(),
            });
            node.events.emit("activity", ());
        }
        if done.is_ok() {
            withdrawn.push(id);
        }
    }
    withdrawn
}

/// `ready` without the routes whose site opted out for Unbrowse (`refuses`, `optout::refuses`), and those, each with
/// why.
pub fn not_opted_out(ready: Vec<String>, routes: &[Route], refuses: impl Fn(&Route) -> Option<String>) -> (Vec<String>, Vec<(String, String)>) {
    let mut out = (Vec::new(), Vec::new());
    for id in ready {
        match routes.iter().find(|r| r.id == id).and_then(&refuses) {
            Some(why) => out.1.push((id, why)),
            None => out.0.push(id),
        }
    }
    out
}

/// How many routes `opted_out` judges at once.
const OPTED_OUT_AT_ONCE: usize = 8;

/// The routes the owner was told this run were skipped or stopped for their site's opt-out: told once each.
static OPTED_OUT_TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static STOPPED_TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn tell_once(told: &std::sync::Mutex<Vec<String>>, route_id: &str) -> bool {
    let mut told = told.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if told.iter().any(|t| t == route_id) {
        return false;
    }
    told.push(route_id.to_string());
    true
}

/// Reads again the robots rules of the sites of the node's own live listings and of the bodies it keeps (at most once
/// an epoch a host, `optout::OPTOUT_RECHECK`). A route whose site has since opted out for Unbrowse (R4.32) is served,
/// spread and announced no more from this node (`share::listed_today` reads what was read here): no withdrawal, no
/// delist, nothing sent to the chain, which a site's opt-out needs none of. Its listing still stands where the chain
/// and other nodes keep it, for the owner to delist if they choose. The owner is told once, by route. Also what the
/// node does at start, before it announces anything (`share::provide_all`): the reads are memory only. Routes are
/// judged [`OPTED_OUT_AT_ONCE`] at a time, each within `optout::JUDGE_DEADLINE`.
pub async fn opted_out(node: &Node) -> Vec<String> {
    let routes: Vec<Route> = store::load_routes().into_iter().filter(|r| r.listing.as_ref().is_some_and(|l| l.live) || r.fetched.is_some()).collect();
    let mut judged = Vec::new();
    for group in routes.chunks(OPTED_OUT_AT_ONCE) {
        let mut set = tokio::task::JoinSet::new();
        for r in group.iter().cloned() {
            set.spawn(async move {
                let why = crate::optout::refuses_async(&r).await;
                (r, why)
            });
        }
        while let Some(done) = set.join_next().await {
            if let Ok((r, Some(why))) = done {
                judged.push((r, why));
            }
        }
    }
    let mut stopped = Vec::new();
    for (r, why) in judged {
        match &r.fetched {
            None => crate::share::stop_serving_own(node, &r.id).await,
            Some(f) => {
                if let Some(net) = node.net.get() {
                    let _ = net.stop_providing_body(&f.content_id).await;
                }
            }
        }
        if r.fetched.is_none() && tell_once(&STOPPED_TOLD, &r.id) {
            store::log_activity(&store::Activity {
                at: store::now(),
                who: "Node".into(),
                site: r.site.clone(),
                what: format!("Stopped serving and announcing your listing of {}: the site opted out of Unbrowse", r.what),
                kind: "list".into(),
                result: "refused".into(),
                ms: None,
                unb: None,
                tx: None,
                note: Some(format!("{why}. Nothing was sent to the chain: the listing stands there until you delist it (Routes, Delist)")),
            });
            node.events.emit("activity", ());
        }
        stopped.push(r.id);
    }
    stopped
}

/// Whether the withdrawal of `route_id` is still to be told this run: the owner hears it once, not on every pass that
/// tries the write again.
fn tell_withdrawal_once(route_id: &str) -> bool {
    static TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut told = TOLD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if told.iter().any(|t| t == route_id) {
        return false;
    }
    told.push(route_id.to_string());
    true
}

/// Delists every route this node lists (including routes currently auto-delisted on failure or carrying pending
/// on-chain listing/withdrawal guards), and keeps each off the network until the owner shares it again. What it
/// delisted; a delist that fails is said and the rest go on.
pub async fn delist_all(node: &std::sync::Arc<Node>) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let mut failed = None;
    for r in store::load_routes().into_iter().filter(|r| {
        let entry = r.listing.as_ref().and_then(|l| l.entry_id.parse::<alloy::primitives::FixedBytes<32>>().ok());
        r.listing.as_ref().is_some_and(|l| l.live)
            || r.auto_delisted_failure
            || entry.is_some_and(crate::chain::has_pending_delist)
            || entry.is_some_and(crate::chain::has_pending_show)
    }) {
        match crate::delist_route(node, r.id.clone()).await {
            Ok(_) => done.push(r.id),
            Err(e) => {
                failed.get_or_insert(format!("delisting {}: {e}", r.id));
            }
        }
    }
    node.events.emit("activity", ());
    match failed {
        Some(e) if done.is_empty() => Err(e),
        Some(e) => Err(format!("delisted {} and stopped: {e}", done.len())),
        None => Ok(done),
    }
}

/// What the owner is told once, the first time the node runs with sharing on.
pub fn notice(mode: ShareMode) -> Option<String> {
    let how = "`unbrowse-node share off` stops it, `unbrowse-node share route <id> off` keeps one route off, and Settings has the same";
    match mode {
        ShareMode::Used => Some(format!(
            "sharing is on: once your agents keep using a route this node learned (passed on {DAYS_EARNED} days or {RUNS_EARNED} times), the node lists it on the network so others can fetch it and you earn its fee. Nothing of your session goes with it; {how}"
        )),
        ShareMode::All => Some(format!("sharing is on for every route: each route this node learns is listed once it has run successfully. Nothing of your session goes with it; {how}")),
        ShareMode::Off => None,
    }
}

/// Says the notice on the node's log the first time it runs with sharing on, and records that it did. The window
/// shows the same once, and marks it seen the same way.
pub fn announce() {
    let _held = store::settings_held();
    let mut s = store::load_settings();
    if s.share_notice_seen {
        return;
    }
    if let Some(n) = notice(s.share_routes) {
        eprintln!("{n}");
        s.share_notice_seen = true;
        let _ = store::save_settings(&s);
    }
}

#[cfg(test)]
mod tests {
    /// A try the node stopped for gas sent nothing, so a node waiting on funds keeps today's listings for when they come.
    #[test]
    fn a_listing_stopped_for_gas_costs_the_day_nothing() {
        let short = chain::needs_gas(&crate::arc::ARC_TESTNET, alloy::primitives::Address::repeat_byte(1), alloy::primitives::U256::ZERO, alloy::primitives::U256::from(1u64));
        assert_eq!(counted_after_failure(3, &short), 2);
        assert_eq!(counted_after_failure(3, crate::LIST_REFUSED_OPTED_OUT_PREFIX), 2, "pre-publish opt-out spends no cap slot");
        assert_eq!(counted_after_failure(3, crate::LIST_REFUSED_MID_PUBLISH_OPTED_OUT_PREFIX), 3, "mid-publish opt-out stays counted");
        assert_eq!(counted_after_failure(3, "the RPC dropped the connection"), 3, "a write that may have landed stays counted");
        assert_eq!(counted_after_failure(0, &short), 0);
    }

    /// Listed means others can find it: a listing no root holds yet says it is waiting, whatever the route's mark says.
    #[test]
    fn a_listing_under_no_root_is_not_shown_listed() {
        let kept = |id: &str, root: Option<alloy::primitives::FixedBytes<32>>, sig: &str| crate::listing::Kept {
            listing: crate::listing::SignedListing {
                route_id: id.into(),
                site: "shop.example".into(),
                content_id: format!("sha256:{}", "ab".repeat(32)),
                agent_id: "42".into(),
                version: 1,
                supersedes: None,
                terms: crate::listing::Terms { description: "search items".into(), response: None, price: Default::default() },
                sig: sig.into(),
            },
            leaf: alloy::primitives::FixedBytes::ZERO,
            root,
        };
        let mut book = crate::listing::Book::default();
        book.listings.push(kept("waits", None, "0x01"));
        book.listings.push(kept("spread", Some(alloy::primitives::FixedBytes::repeat_byte(1)), "0x01"));
        book.listings.push(kept("unsigned", None, ""));
        let row = |id: &str| RouteView { standing: Waiting::Listed, id: id.into(), site: String::new(), what: String::new(), share: None, passed: 0, days: 0 };
        let mut v = View {
            mode: ShareMode::Used,
            per_day: Some(1),
            listed_today: 0,
            listing_budget_usdc_per_day: None,
            listing_spent_today_usdc: 0.0,
            blocked: None,
            routes: vec![row("waits"), row("spread"), row("unsigned")],
        };
        unspread(&mut v, &book, false);
        assert_eq!(v.routes[0].standing, Waiting::Unspread { poster: false });
        assert_eq!(v.routes[1].standing, Waiting::Listed);
        assert_eq!(v.routes[2].standing, Waiting::Unsigned, "waiting for the owner's wallet to sign it");
    }

    use super::*;
    use crate::store::{Listing, RouteStats};

    /// Today's listing count that is there and can't be read is never a fresh day: that would list the day's cap again.
    #[test]
    fn a_days_count_that_doesnt_read_is_never_a_fresh_day() {
        let _home = store::scratch_home("autolist-day-spoiled");
        assert!(today().is_ok_and(|d| d.listed == 0));
        std::fs::write(today_path(), b"{ not json").unwrap();
        assert!(today().is_err());
    }

    /// A route a node learned of a public search: nothing of the session in its body.
    fn route(id: &str, site: &str, passed: u64, days: u32) -> Route {
        let mut r: Route = serde_json::from_value(serde_json::json!({
            "id": id, "site": site, "what": "search items", "method": "GET", "path": "/api/items",
            "root": format!("https://{site}/"), "inputs": [{ "name": "q", "secret": false, "default": "lamps" }], "steps": 1,
            "browser_assisted": false, "walk_without_fragment": true, "read_by": crate::store::ReadBy::current(), "write": false, "provisional": false, "learned_at": 1,
            "graph": { "provisional": false, "steps": [{ "exchange": 0, "method": "GET", "status": 200, "url": format!("https://{site}/api/items?q={{q}}"),
                "needs_browser": false, "fields": [{ "loc": { "in": "query", "key": "q" }, "class": "input", "name": "q", "secret": false, "default": "lamps" }] }] }
        }))
        .unwrap();
        r.stats = RouteStats { calls: passed, passed, pass_days: days, last_pass_day: 1, ..Default::default() };
        r
    }

    /// A route whose site opted out for Unbrowse in its robots rules is left out of the pass, and says why; the rest
    /// go on, in order. The real rules, read as the node reads them (`optout::refuses`), with the site's file injected.
    #[test]
    fn a_route_whose_site_opted_out_is_never_listed() {
        let (ok, out) = (route("a", "keeps.optout-list.example", 9, 9), route("b", "leaves.optout-list.example", 9, 9));
        crate::optout::ANSWERS.locked().insert("https://leaves.optout-list.example:443".into(), Some("User-agent: Unbrowse\nDisallow: /api".into()));
        crate::optout::ANSWERS.locked().insert("https://keeps.optout-list.example:443".into(), Some("User-agent: *\nDisallow: /".into()));
        let routes = vec![ok, out];
        let (ready, skipped) = not_opted_out(vec!["b".into(), "a".into()], &routes, crate::optout::refuses);
        assert_eq!(ready, ["a"], "a wildcard disallow lists on");
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].0 == "b" && skipped[0].1.contains("ask Unbrowse not to call /api/items"), "{skipped:?}");
        // What was read stands for what is served: the listing of b is served no more.
        let mut listed = routes[1].clone();
        listed.listing = Some(crate::store::Listing { entry_id: String::new(), tx: String::new(), listed_at: 1, live: true });
        assert!(!crate::share::listed_today(&listed) && crate::optout::known_refusal(&listed).is_some());
    }

    /// Settings in mode `m`, the owner shown what the node shares.
    fn mode(m: ShareMode) -> Settings {
        Settings { share_routes: m, share_previewed: true, ..Settings::default() }
    }

    /// Signed in before every route in these tests was learned (`learned_at` 1).
    const SIGNED_IN: Option<u64> = Some(0);

    /// The first listing waits for the owner to see what is shared, or for a day after the node told them: a node run
    /// from a shell alone isn't stuck.
    /// A route listed under contracts the network has since deployed again isn't listed under these: it reads as not
    /// listed and lists afresh; one listed in this deployment's book stays listed, and one the owner delisted stays
    /// delisted.
    #[test]
    fn a_route_listed_under_an_earlier_deployment_lists_again() {
        use alloy::primitives::FixedBytes;
        let listed = |id: &str, entry: FixedBytes<32>, live: bool| {
            let mut r = route(id, "shop.example", 0, 0);
            r.listing = Some(store::Listing { entry_id: format!("{entry:#x}"), tx: String::new(), listed_at: 1, live });
            r
        };
        let content_id = format!("sha256:{}", "ab".repeat(32));
        let here = chain::content_entry_id(&content_id);
        let signed = crate::listing::SignedListing {
            route_id: "here".into(),
            site: "shop.example".into(),
            content_id,
            agent_id: "42".into(),
            version: 1,
            supersedes: None,
            terms: crate::listing::Terms { description: "search items".into(), response: None, price: Default::default() },
            sig: String::new(),
        };
        let mut book = crate::listing::Book::default();
        book.listings.push(crate::listing::Kept { listing: signed, leaf: FixedBytes::ZERO, root: None });
        let routes = listed_here(vec![listed("here", here, true), listed("before", FixedBytes::repeat_byte(2), true), listed("delisted", FixedBytes::repeat_byte(3), false)], &book);
        let of = |id: &str| routes.iter().find(|r| r.id == id).unwrap().listing.clone();
        assert!(of("here").is_some(), "listed in this deployment's book");
        assert!(of("before").is_none(), "listed under the earlier deployment: lists afresh");
        assert!(of("delisted").is_some_and(|l| !l.live), "the owner's delist stands");
    }

    #[test]
    fn the_preview_is_seen_or_told_a_day_before() {
        let now = 1_000_000;
        let s = Settings { share_previewed: false, ..mode(ShareMode::Used) };
        assert!(!preview_done(&s, now));
        assert!(!preview_done(&Settings { share_preview_told: Some(now - 60), ..s.clone() }, now), "told a minute ago");
        assert!(preview_done(&Settings { share_preview_told: Some(now - PREVIEW_GRACE_SECS), ..s.clone() }, now), "told a day ago");
        assert!(preview_done(&Settings { share_previewed: true, ..s }, now), "looked");
    }

    /// A route learned from the owner's own browsing is listed by default after sign-in like any other (spec §72.1),
    /// and the owner can keep it private.
    #[test]
    fn the_owners_own_routes_list_by_default_after_sign_in() {
        let s = mode(ShareMode::Used);
        let mut yours = route("y", "d.example", 9, 9);
        yours.yours = true;
        assert_eq!(plan(&[yours.clone()], &s, SIGNED_IN).0, ["y"]);
        yours.share = Some(false);
        assert_eq!(plan(&[yours], &s, SIGNED_IN).1["y"], Waiting::OptedOut);
    }

    /// No route is listed while the node is off the network, and once the node joins, routes learned earlier backfill
    /// automatically alongside routes learned after, subject to preview approval
    /// (`decide.delist-on-failure-and-backfill-listing`).
    #[test]
    fn routes_stay_local_until_sign_in_and_list_by_default_after() {
        let s = mode(ShareMode::All);
        let mut before = route("before", "a.example", 9, 9);
        before.learned_at = 100;
        let mut after = route("after", "b.example", 9, 9);
        after.learned_at = 300;
        let (ready, standing) = plan(&[before.clone(), after.clone()], &s, None);
        assert!(ready.is_empty(), "off the network");
        assert_eq!(standing["before"], Waiting::Local { signed_in: false });
        assert_eq!(standing["after"], Waiting::Local { signed_in: false });

        let (ready, standing) = plan(&[before.clone(), after.clone()], &s, Some(200));
        assert_eq!(ready, ["after", "before"], "existing routes backfill alongside new ones once on the network");
        assert_eq!(standing["before"], Waiting::Queued);
        assert_eq!(standing["after"], Waiting::Queued);

        // Even a route stamped `local = Some(true)` while offline backfills once the node is on the network.
        let mut marked = after.clone();
        marked.local = Some(true);
        assert_eq!(plan(&[marked], &s, Some(200)).0, ["after"], "pre-network mark backfills once online");

        // Without explicit enable/approval, the first listing still waits on preview.
        let unseen = Settings { share_previewed: false, ..s };
        let (ready, standing) = plan(&[after], &unseen, Some(200));
        assert!(ready.is_empty());
        assert_eq!(standing["after"], Waiting::Preview);
    }

    #[test]
    fn failed_live_route_auto_delists_and_blocks_relist_until_recovered() {
        let s = mode(ShareMode::All);
        let mut live = route("broken", "shop.example", 6, 3);
        live.listing = Some(Listing { entry_id: "0x1".into(), tx: "0x2".into(), listed_at: 1, live: true });
        assert!(crate::share::listed_today(&live), "healthy live route is served");
        assert!(failed_live(std::slice::from_ref(&live)).is_empty());

        // Real call failure increments consecutive_failures -> stops local serving immediately and schedules withdraw.
        live.stats.consecutive_failures = 1;
        live.stats.last_error = Some("HTTP 500".into());
        assert!(!crate::share::listed_today(&live), "failing route stops serving immediately");
        assert_eq!(failed_live(std::slice::from_ref(&live)), vec![("broken".into(), "HTTP 500".into())]);

        // Wire view strips internal bookkeeping so KeptRoute schema stays strict.
        let shown = live.clone().shown();
        assert_eq!(shown.stats.consecutive_failures, 0);
        assert!(!shown.auto_delisted_failure);

        // After auto-delist (`live = false`, `auto_delisted_failure = true`, `share` untouched), autolist holds it off
        // as `Waiting::Failed` while consecutive_failures > 0.
        live.listing.as_mut().unwrap().live = false;
        live.auto_delisted_failure = true;
        let (ready, standing) = plan(std::slice::from_ref(&live), &s, SIGNED_IN);
        assert!(ready.is_empty(), "failing route must not re-list");
        assert_eq!(standing["broken"], Waiting::Failed { error: "HTTP 500".into() });

        // Once repaired and passing again (`passed_at` clears consecutive_failures), it becomes eligible to re-list.
        live.stats.passed_at(100_000);
        assert_eq!(live.stats.consecutive_failures, 0);
        let (ready, standing) = plan(std::slice::from_ref(&live), &s, SIGNED_IN);
        assert_eq!(ready, ["broken"], "recovered auto-delisted route becomes eligible to re-list");
        assert_eq!(standing["broken"], Waiting::Queued);

        // Contrast: a manually delisted route (`auto_delisted_failure = false`, `share = None` or `Some(false)`) stays OptedOut.
        let mut manual = route("manual", "shop.example", 6, 3);
        manual.listing = Some(Listing { entry_id: "0x3".into(), tx: "0x4".into(), listed_at: 1, live: false });
        manual.auto_delisted_failure = false;
        let (ready, standing) = plan(&[manual], &s, SIGNED_IN);
        assert!(ready.is_empty());
        assert_eq!(standing["manual"], Waiting::OptedOut, "manual delist still stands");

        // A manually listed route below `RUNS_EARNED` (`share = None`, `passed = 2 < 5` in `Used` mode, even with
        // global preview still unapproved) that auto-delists on failure restores immediately on its very next passing
        // call (`passed = 3`), without stalling behind `BelowThreshold` or `Preview` — while `ShareMode::Off` still
        // holds it off.
        let used_unpreviewed = Settings { share_routes: ShareMode::Used, share_previewed: false, ..Settings::default() };
        let mut manual_listed = route("manual-below", "shop.example", 2, 1);
        manual_listed.listing = Some(Listing { entry_id: "0x5".into(), tx: "0x6".into(), listed_at: 1, live: false });
        manual_listed.auto_delisted_failure = true;
        manual_listed.stats.consecutive_failures = 1;
        manual_listed.stats.last_error = Some("HTTP 404".into());
        let (ready, standing) = plan(std::slice::from_ref(&manual_listed), &used_unpreviewed, SIGNED_IN);
        assert!(ready.is_empty());
        assert_eq!(standing["manual-below"], Waiting::Failed { error: "HTTP 404".into() });
        manual_listed.stats.passed_at(100_000);
        assert_eq!(manual_listed.stats.passed, 3, "still below RUNS_EARNED");
        assert_eq!(manual_listed.stats.consecutive_failures, 0);
        let (ready, standing) = plan(std::slice::from_ref(&manual_listed), &used_unpreviewed, SIGNED_IN);
        assert_eq!(ready, ["manual-below"], "recovered manually-listed route queues immediately on its next pass");
        assert_eq!(standing["manual-below"], Waiting::Queued);
        let (ready_off, standing_off) = plan(&[manual_listed], &mode(ShareMode::Off), SIGNED_IN);
        assert!(ready_off.is_empty());
        assert_eq!(standing_off["manual-below"], Waiting::Off, "ShareMode::Off still holds auto-relist off");
    }

    #[test]
    fn pre_network_routes_backfill_when_network_turns_on_without_preview_stall() {
        let _one = crate::testchain::one_at_a_time_blocking();
        store::scratch_home("backfill-pre-network");
        let me = "0x00000000000000000000000000000000000000b1";
        crate::link::set_node(me);

        // Learn a route while the node is off the network (terms not yet accepted).
        let mut pre = route("pre-net", "catalog.example", 6, 3);
        pre.learned_at = 100;
        let (kept, _) = store::keep_learned(pre).unwrap();
        assert_eq!(kept.local, Some(true), "recorded as learned while offline");
        let (ready, standing) = plan(&store::load_routes(), &store::load_settings(), signed_in_since());
        assert!(ready.is_empty());
        assert_eq!(standing["pre-net"], Waiting::Local { signed_in: false });

        // Owner accepts terms with network on -> skips 24h preview stall and queues pre-network route immediately.
        let after_terms = crate::accept_terms(false).unwrap();
        assert!(after_terms.share_previewed, "explicitly joining network skips 24h preview stall");
        let since = signed_in_since();
        assert!(since.is_some(), "node is now on the network");
        let (ready, standing) = plan(&store::load_routes(), &after_terms, since);
        assert_eq!(ready, ["pre-net"], "pre-network route backfills immediately");
        assert_eq!(standing["pre-net"], Waiting::Queued);

        // Likewise when sharing starts Off and owner turns it on via save_settings.
        store::save_settings(&Settings { share_routes: ShareMode::Off, share_previewed: false, ..after_terms }).unwrap();
        let saved = crate::save_settings(Settings { share_routes: ShareMode::All, ..store::load_settings() }).unwrap();
        assert!(saved.share_previewed, "enabling sharing from Off approves preview immediately");
        let (ready, _) = plan(&store::load_routes(), &saved, since);
        assert_eq!(ready, ["pre-net"]);
        *crate::link::NODE.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    #[tokio::test]
    async fn funding_and_enable_wake_background_backfill_loop() {
        let _one = crate::testchain::one_at_a_time().await;
        store::scratch_home("backfill-wake");
        // Clear any leftover stored permit from earlier tests.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(5), WAKE.notified()).await;

        // `accept_terms(false)` wakes WAKE immediately.
        crate::accept_terms(false).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), WAKE.notified()).await.is_ok(),
            "accept_terms(false) must wake background backfill loop"
        );

        // Turning sharing Off -> Used via `save_settings` wakes WAKE immediately.
        store::save_settings(&Settings { share_routes: ShareMode::Off, ..store::load_settings() }).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(5), WAKE.notified()).await;
        crate::save_settings(Settings { share_routes: ShareMode::Used, ..store::load_settings() }).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), WAKE.notified()).await.is_ok(),
            "enabling sharing in save_settings must wake background backfill loop"
        );

        // Direct `wake()` (called on faucet / deposit / top_up / link / recovery) wakes WAKE and clears retry backoff.
        state().blocked = Some(Blocked::NetworkOff);
        wake();
        assert!(state().blocked.is_none());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), WAKE.notified()).await.is_ok(),
            "wake() must notify WAKE"
        );
    }

    #[test]
    fn auto_delist_reason_matches_only_own_live_real_failures_and_drift() {
        let mut live = route("r1", "shop.example", 6, 3);
        live.listing = Some(Listing { entry_id: "0x1".into(), tx: "0x2".into(), listed_at: 1, live: true });
        let base_res = || crate::run::CallResult {
            ok: true,
            ms: 10,
            data: None,
            error: None,
            possible_commit: false,
            retry: None,
            truncated: None,
            refused: None,
            rate_limited: None,
            variant: None,
            fields: None,
            more: None,
            browser: false,
            fell_back: Vec::new(),
            unheld: None,
            learned_again: None,
            records: None,
            failure_stands: false,
            whole: None,
            issued_cookies: Vec::new(),
        };
        let fail_res = || {
            let mut r = base_res();
            r.ok = false;
            r.error = Some("HTTP 503".into());
            r
        };
        assert_eq!(auto_delist_reason(&live, &base_res()), None, "passing call never delists");

        let fail = fail_res();
        assert_eq!(auto_delist_reason(&live, &fail).as_deref(), Some("HTTP 503"));

        let mut fail_no_msg = fail_res();
        fail_no_msg.error = None;
        assert_eq!(auto_delist_reason(&live, &fail_no_msg).as_deref(), Some("the last call failed"));

        let mut pc = fail_res();
        pc.possible_commit = true;
        assert_eq!(auto_delist_reason(&live, &pc), None, "possible_commit never delists");

        let mut refused = fail_res();
        refused.refused = Some("private host".into());
        assert_eq!(auto_delist_reason(&live, &refused), None, "refused-before-send never delists");

        let mut standing_404 = fail_res();
        standing_404.error = Some("the site answered 404".into());
        standing_404.failure_stands = true;
        assert_eq!(auto_delist_reason(&live, &standing_404), None, "missing-item failure_stands never delists healthy route");

        let mut drifted = base_res();
        drifted.learned_again = Some("r2".into());
        assert!(auto_delist_reason(&live, &drifted).unwrap().contains("r2"));

        let mut not_live = live.clone();
        not_live.listing.as_mut().unwrap().live = false;
        assert_eq!(auto_delist_reason(&not_live, &fail), None);

        let mut fetched = live.clone();
        fetched.fetched = Some(crate::store::Fetched {
            entry_id: "0x1".into(),
            route_id: "r1".into(),
            agent_id: "a".into(),
            content_id: "c".into(),
            listed_as: "x".into(),
            fetched_at: 1,
        });
        assert_eq!(auto_delist_reason(&fetched, &fail), None);
    }

    #[tokio::test]
    async fn delist_failed_withdraw_failed_and_share_route_handle_edge_cases() {
        let _one = crate::testchain::one_at_a_time().await;
        let _home = store::scratch_home("autolist-delist-failed");
        let node = crate::testchain::node("autolist-df");
        assert!(delist_failed(&node, "missing".into(), None, None, false).await.is_err());

        let mut plain = route("plain", "shop.example", 6, 3);
        store::save_route(&plain).unwrap();
        assert!(delist_failed(&node, "plain".into(), Some("err".into()), None, false).await.is_ok(), "non-live route is a no-op");
        assert!(withdraw_failed(&node).await.is_empty());

        // Toggle share_route on and off: turning on shares ONLY that route (without flipping global `share_previewed`
        // for unrelated routes!); turning off clears `auto_delisted_failure`.
        let mut unrelated = route("unrelated", "other.example", 6, 3);
        unrelated.local = Some(false);
        store::save_route(&unrelated).unwrap();
        plain.local = Some(false);
        plain.auto_delisted_failure = true;
        store::save_route(&plain).unwrap();
        store::save_settings(&crate::terms::acknowledged(
            Settings { share_routes: ShareMode::Used, share_previewed: false, ..Settings::default() },
            false,
        ))
        .unwrap();
        let on = share_route(&node, "plain".into(), true).await.unwrap();
        assert_eq!(on.share, Some(true));
        assert!(!store::load_settings().share_previewed, "sharing one route must not approve global preview");
        let (ready, standing) = plan(&[on.clone(), unrelated.clone()], &store::load_settings(), SIGNED_IN);
        assert_eq!(ready, ["plain"], "explicitly shared route queues immediately");
        assert_eq!(standing["unrelated"], Waiting::Preview, "unrelated route stays behind preview hold");
        let off = share_route(&node, "plain".into(), false).await.unwrap();
        assert_eq!(off.share, Some(false));
        assert!(!off.auto_delisted_failure);

        // `list_route` refuses any route with `consecutive_failures > 0`, and `counted_after_failure` uncounts both
        // budget-blocked and failing-route refusals (nothing was sent on chain).
        let mut failing_unlisted = route("fail-unlisted", "shop.example", 6, 3);
        failing_unlisted.stats.consecutive_failures = 1;
        failing_unlisted.stats.last_error = Some("HTTP 502".into());
        store::save_route(&failing_unlisted).unwrap();
        let list_err = crate::list_route(&node, "fail-unlisted".into()).await.unwrap_err();
        assert!(list_err.starts_with(crate::LIST_REFUSED_FAILING_PREFIX), "unexpected error: {list_err}");
        assert_eq!(counted_after_failure(3, &list_err), 2, "pre-publish failing-route refusal uncounts day cap");
        assert_eq!(
            counted_after_failure(3, &format!("{} (HTTP 500); it will list once a call passes", crate::LIST_REFUSED_MID_PUBLISH_PREFIX)),
            3,
            "mid-publish failure after publish ran stays counted against day cap"
        );
        let budget_err = "today's daily route-listing budget ($0.00 of $0.00 USDC) is spent; the route stays listed for free without upfront spend";
        assert_eq!(counted_after_failure(3, budget_err), 2, "budget stop uncounts day cap");

        // Budget-blocked relists get `now` backoff so lower-ranked free-list routes are not starved, while
        // `retry_now()` clears them immediately when budget or settings change.
        let now = store::now();
        state().failed.insert("high-relist".into(), (now, budget_err.into()));
        let eligible: Vec<String> = ["high-relist", "free-new"]
            .into_iter()
            .filter(|id| state().failed.get(*id).is_none_or(|(at, _)| now >= at + RETRY_AFTER))
            .map(str::to_string)
            .collect();
        assert_eq!(eligible, ["free-new"], "budget-blocked relist backs off so free-list routes are not starved");
        retry_now();
        assert!(!state().failed.contains_key("high-relist"), "retry_now clears budget-blocked relists immediately");

        // Late on-chain auto-delist reconciliation (`auto_delisted_failure = true` persisted before `delistEntry`):
        // if a passing call clears `consecutive_failures` and `mend_listings` later marks `live = false`, the route
        // queues to recover rather than turning permanently `OptedOut`.
        let mut late_mended = route("late-delist", "shop.example", 6, 3);
        late_mended.listing = Some(Listing { entry_id: "0x9".into(), tx: "0x10".into(), listed_at: 1, live: false });
        late_mended.auto_delisted_failure = true;
        late_mended.stats.consecutive_failures = 0;
        let (ready_late, standing_late) = plan(&[late_mended.clone()], &mode(ShareMode::Used), SIGNED_IN);
        assert_eq!(ready_late, ["late-delist"], "late auto-delist remains recoverable, never permanently OptedOut");
        assert_eq!(standing_late["late-delist"], Waiting::Queued);

        // Full daily new-listing cap (`list_per_day = Some(1)`, `listed_today = 1`): recovering an already-shared
        // route (`auto_delisted_failure = true`) does NOT hit `CapReached` or burn a new-listing slot, while a
        // brand-new route still respects `CapReached { per_day: 1 }`.
        let mut brand_new = route("brand-new", "new.example", 6, 3);
        brand_new.local = Some(false);
        let recovering_set: std::collections::HashSet<String> = ["late-delist".into()].into_iter().collect();
        let ready_both = vec!["brand-new".to_string(), "late-delist".to_string()];
        assert_eq!(
            this_pass_entries(&ready_both, &recovering_set, Some(1), 1),
            vec![("late-delist".into(), true)],
            "recovery bypasses full daily new-listing cap while new route stays capped"
        );
        let mut capped = mode(ShareMode::Used);
        capped.list_per_day = Some(1);
        store::save_settings(&crate::terms::acknowledged(capped, false)).unwrap();
        store::write_json(&today_path(), &unbrowse_files::AUTOLIST, &Today { day: store::now() / 86_400, listed: 1 }).unwrap();
        let v = view_of(vec![brand_new, late_mended]);
        let st_of = |id: &str| v.routes.iter().find(|r| r.id == id).unwrap().standing.clone();
        assert_eq!(st_of("late-delist"), Waiting::Queued, "recovered route is Queued even when daily cap is full");
        assert_eq!(st_of("brand-new"), Waiting::CapReached { per_day: 1 }, "new route still hits CapReached");

        // Stale withdrawal guards: once a passing call clears `consecutive_failures`, neither a stale `withdraw_failed`
        // snapshot (`require_failing = true`), nor a delayed `spawn_delist_failed` (`passed > expected_passed`), nor
        // `delist_route_for(..., false)` under `_book` may overwrite the recovery or delist the healthy route.
        let mut recovered = route("recovered", "shop.example", 5, 2);
        recovered.listing = Some(Listing { entry_id: "0x1".into(), tx: "0x2".into(), listed_at: 1, live: true });
        recovered.stats.consecutive_failures = 1;
        recovered.stats.last_error = Some("HTTP 500".into());
        recovered.stats.passed_at(store::now()); // passes becomes 6, consecutive_failures resets to 0
        store::save_route(&recovered).unwrap();
        let r1 = delist_failed(&node, "recovered".into(), Some("stale snapshot".into()), None, true).await.unwrap();
        assert_eq!(r1.stats.consecutive_failures, 0, "stale withdraw_failed must not set failures back to 1");
        assert!(r1.listing.as_ref().is_some_and(|l| l.live), "stale withdraw_failed must not delist recovered route");
        let r2 = delist_failed(&node, "recovered".into(), Some("stale spawn".into()), Some(5), false).await.unwrap();
        assert_eq!(r2.stats.consecutive_failures, 0, "delayed spawn_delist_failed must not clobber recovery");
        assert!(r2.listing.as_ref().is_some_and(|l| l.live), "delayed spawn_delist_failed must not delist recovered route");
        let r3 = crate::delist_route_for(&node, "recovered".into(), false).await.unwrap();
        assert!(r3.listing.as_ref().is_some_and(|l| l.live), "delist_route_for(!opt_out) aborts on recovered route");
        let after_rec = store::load_route("recovered").unwrap();
        assert_eq!(after_rec.stats.consecutive_failures, 0);
        assert!(!after_rec.auto_delisted_failure);
        assert!(after_rec.listing.as_ref().is_some_and(|l| l.live));

        // Live failing route on a node without Settlement still records consecutive_failures >= 1, logs activity once,
        // and clears the notice flag on `clear_failure_withdrawal_told`.
        let mut live = route("live-fail", "shop.example", 6, 3);
        live.listing = Some(Listing { entry_id: "0x1".into(), tx: "0x2".into(), listed_at: 1, live: true });
        store::save_route(&live).unwrap();
        clear_failure_withdrawal_told("live-fail");
        let ok_res = crate::run::CallResult {
            ok: true,
            ms: 10,
            data: None,
            error: None,
            possible_commit: false,
            retry: None,
            truncated: None,
            refused: None,
            rate_limited: None,
            variant: None,
            fields: None,
            more: None,
            browser: false,
            fell_back: Vec::new(),
            unheld: None,
            learned_again: None,
            records: None,
            failure_stands: false,
            whole: None,
            issued_cookies: Vec::new(),
        };
        assert!(!spawn_delist_failed(&node, &live, &ok_res), "passing call never spawns delist");
        let fail_res = crate::run::CallResult { ok: false, error: Some("HTTP 500".into()), ..ok_res };
        assert!(spawn_delist_failed(&node, &live, &fail_res), "failing own live route spawns background delist");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = delist_failed(&node, "live-fail".into(), Some("HTTP 500".into()), None, false).await;
        let updated = store::load_route("live-fail").unwrap();
        assert!(updated.stats.consecutive_failures >= 1);
        assert_eq!(updated.stats.last_error.as_deref(), Some("HTTP 500"));
        assert!(!crate::share::listed_today(&updated));
        assert!(withdraw_failed(&node).await.is_empty(), "without Settlement, delist stays pending");
        clear_failure_withdrawal_told("live-fail");
    }

    /// In `used` mode a route waits until the node's agents keep using it, and is listed from the run that crosses
    /// the line: on enough days, or enough runs on one.
    #[test]
    fn a_route_is_listed_once_its_use_crosses_the_threshold() {
        let s = mode(ShareMode::Used);
        let mut r = route("r", "shop.example", 1, 1);
        let (ready, standing) = plan(std::slice::from_ref(&r), &s, SIGNED_IN);
        assert!(ready.is_empty());
        assert!(matches!(standing["r"], Waiting::BelowThreshold { days: 1, runs: 1, .. }), "{:?}", standing["r"]);
        // Two more days of use.
        for day in [2, 3] {
            r.stats.passed_at(day * 86_400 + 5);
        }
        assert_eq!(r.stats.pass_days, 3);
        assert_eq!(plan(std::slice::from_ref(&r), &s, SIGNED_IN).0, ["r"], "three days earns it");
        // Or many runs in one day.
        let mut busy = route("b", "shop.example", 0, 0);
        for i in 0..RUNS_EARNED {
            busy.stats.passed_at(86_400 * 9 + i);
        }
        assert_eq!(busy.stats.pass_days, 1, "a burst is one day");
        assert_eq!(plan(&[busy], &s, SIGNED_IN).0, ["b"], "{RUNS_EARNED} runs earn it");
    }

    /// The most used routes go first, so a node short of gas or at its cap spends it where agents spend theirs.
    #[test]
    fn the_most_used_routes_are_listed_first() {
        let routes = [route("few", "a.example", 5, 1), route("most", "b.example", 40, 9), route("some", "c.example", 12, 3)];
        assert_eq!(plan(&routes, &mode(ShareMode::Used), SIGNED_IN).0, ["most", "some", "few"]);
        assert_eq!(plan(&routes, &mode(ShareMode::All), SIGNED_IN).0, ["most", "some", "few"]);
    }

    /// Default sharing has no daily cap (removing the 5/day limit), while an explicit owner cap still holds.
    #[test]
    fn default_sharing_has_no_daily_listing_cap() {
        let ready: Vec<String> = (0..10).map(|i| format!("r{i}")).collect();
        assert_eq!(Settings::default().list_per_day(), None, "no daily listing limit by default");
        assert_eq!(ShareMode::Used.per_day(), None);
        assert_eq!(ShareMode::All.per_day(), None);
        assert_eq!(ShareMode::Off.per_day(), Some(0));
        assert_eq!(this_pass(&ready, None, 0), ["r0", "r1"], "a pass still paces at PER_TICK");
        assert_eq!(this_pass(&ready, None, 5), ["r0", "r1"], "no stop after 5 listings in a day");
        assert_eq!(this_pass(&ready, None, 100), ["r0", "r1"], "uncapped across the day");

        let _home = store::scratch_home("autolist-uncapped-view");
        store::save_settings(&Settings { share_routes: ShareMode::All, share_previewed: true, list_per_day: None, ..Settings::default() }).unwrap();
        let today_num = store::now() / 86_400;
        store::write_json(&today_path(), &unbrowse_files::AUTOLIST, &Today { day: today_num, listed: 10 }).unwrap();
        let routes: Vec<Route> = (0..7).map(|i| Route { local: Some(false), ..route(&format!("r{i}"), &format!("s{i}.example"), 6, 3) }).collect();
        let v = view_of(routes);
        assert_eq!(v.per_day, None);
        assert!(v.routes.iter().all(|r| !matches!(r.standing, Waiting::CapReached { .. })), "no route hits CapReached when uncapped: {:?}", v.routes.iter().map(|r| &r.standing).collect::<Vec<_>>());
    }

    /// Each pass lists a few, and when the owner sets an explicit daily cap it holds.
    #[test]
    fn the_daily_cap_holds() {
        let ready: Vec<String> = (0..10).map(|i| format!("r{i}")).collect();
        assert_eq!(this_pass(&ready, Some(5), 0), ["r0", "r1"], "a pass lists at most PER_TICK");
        assert_eq!(this_pass(&ready, Some(5), 4), ["r0"], "one left today");
        assert!(this_pass(&ready, Some(5), 5).is_empty(), "the cap is reached");
        assert!(this_pass(&ready, Some(5), 9).is_empty());
        assert_eq!(Settings::default().list_per_day(), ShareMode::Used.per_day());
        assert_eq!(Settings { list_per_day: Some(1), ..mode(ShareMode::All) }.list_per_day(), Some(1), "the owner's number wins");
        assert_eq!(Settings { list_per_day: Some(9), ..mode(ShareMode::Off) }.list_per_day(), Some(0), "off lists nothing");
        // A new day starts the count again; the same day keeps it, a restart included.
        assert_eq!(Today { day: 3, listed: 5 }.on(3).listed, 5);
        assert_eq!(Today { day: 3, listed: 5 }.on(4), Today { day: 4, listed: 0 });
    }

    /// Opted in to everything, a route is listed after its first successful run, and not before.
    #[test]
    fn all_lists_every_route_after_its_first_successful_run() {
        let s = mode(ShareMode::All);
        let fresh = route("fresh", "a.example", 0, 0);
        let once = route("once", "b.example", 1, 1);
        let (ready, standing) = plan(&[fresh, once], &s, SIGNED_IN);
        assert_eq!(ready, ["once"]);
        assert_eq!(standing["fresh"], Waiting::NotRunYet, "a recording that never ran is never published");
    }

    /// Off lists nothing, however much a route is used; a route the owner shares by hand is theirs to share.
    #[test]
    fn off_lists_nothing() {
        let s = mode(ShareMode::Off);
        let (ready, standing) = plan(&[route("r", "a.example", 50, 20)], &s, SIGNED_IN);
        assert!(ready.is_empty());
        assert_eq!(standing["r"], Waiting::Off);
        let mut mine = route("m", "a.example", 1, 1);
        mine.share = Some(true);
        assert_eq!(plan(&[mine], &s, SIGNED_IN).0, ["m"]);
    }

    /// The owner's exclusions and opt-outs, and the routes that can't be shared, keep a route off in every mode; a
    /// route listed and live, or delisted before, is never listed again by itself.
    #[test]
    fn exclusions_and_opt_outs_keep_a_route_off() {
        let mut s = mode(ShareMode::All);
        s.excluded = vec!["private.example".into()];
        let excluded = route("x", "api.private.example", 9, 9);
        let mut opted = route("o", "a.example", 9, 9);
        opted.share = Some(false);
        let mut delisted = route("d", "b.example", 9, 9);
        delisted.listing = Some(Listing { entry_id: "0x1".into(), tx: "0x2".into(), listed_at: 1, live: false });
        let mut listed = route("l", "c.example", 9, 9);
        listed.listing = Some(Listing { entry_id: "0x3".into(), tx: "0x4".into(), listed_at: 1, live: true });
        let mut session = route("s", "e.example", 9, 9);
        // A body that would carry the contributor's session value is refused, not scrubbed.
        session.graph.steps[0].fields.push(serde_json::from_value(serde_json::json!({ "loc": { "in": "header", "key": "authorization" }, "class": "constant", "value": "Bearer abc.def", "origin": null })).unwrap());
        let (ready, standing) = plan(&[excluded, opted, delisted.clone(), listed, session], &s, SIGNED_IN);
        assert!(ready.is_empty(), "{ready:?}");
        assert_eq!(standing["x"], Waiting::Excluded { host: "api.private.example".into() });
        assert_eq!(standing["o"], Waiting::OptedOut);
        assert_eq!(standing["d"], Waiting::OptedOut, "a delist stands");
        assert_eq!(standing["l"], Waiting::Listed);
        assert!(matches!(&standing["s"], Waiting::NotShareable { reason } if !reason.is_empty()), "{:?}", standing["s"]);
        // Shared again by the owner, the delisted route is listed once more.
        delisted.share = Some(true);
        assert_eq!(plan(&[delisted], &s, SIGNED_IN).0, ["d"]);
    }

    /// A listing stands only while its route would be listed today. One made under an older reader of its walk (or by a
    /// build from before the guard) is served, spread and announced no more at once, its withdrawal is made by the
    /// node's one delist path, and the owner is told once in the activity log, not on every pass. A listing whose route
    /// still lists is untouched.
    #[tokio::test]
    async fn a_listing_whose_route_no_longer_lists_is_withdrawn() {
        let _one = crate::testchain::one_at_a_time().await;
        let _home = store::scratch_home("autolist-withdraw");
        let listed = |r: Route| Route { listing: Some(Listing { entry_id: "0x1".into(), tx: String::new(), listed_at: 1, live: true }), local: Some(false), ..r };
        let stale = Route { read_by: None, ..listed(route("stale", "shop.example", 3, 2)) };
        let fresh = listed(route("fresh", "shop.example", 3, 2));
        store::save_route(&stale).unwrap();
        store::save_route(&fresh).unwrap();
        assert_eq!(no_longer_listed(&store::load_routes()).into_iter().map(|(id, _)| id).collect::<Vec<_>>(), ["stale"]);
        assert!(!crate::share::listed_today(&stale), "not served, spread or announced from now");
        assert!(crate::share::listed_today(&fresh));
        let node = crate::testchain::node("autolist-withdraw");
        withdraw_refused(&node).await;
        withdraw_refused(&node).await;
        let told: Vec<_> = store::read_activity(100).into_iter().filter(|a| a.what.starts_with("Withdrew the listing")).collect();
        assert_eq!(told.len(), 1, "told once, however many passes try the write");
        assert!(told[0].what.contains("Walk the page again"), "{}", told[0].what);
        assert!(!crate::share::listed_today(&store::load_route("stale").unwrap()));
        let after = store::load_route("fresh").unwrap();
        assert!(after.listing.is_some_and(|l| l.live) && after.share.is_none(), "a listing whose route still lists is untouched");
    }

    /// With no Settlement on the node's chain nothing is listed, and the owner is shown why.
    #[tokio::test]
    async fn no_listing_without_settlement() {
        let _one = crate::testchain::one_at_a_time().await;
        let home = store::scratch_home("autolist-no-settlement");
        let s = Settings { share_routes: ShareMode::All, share_previewed: true, ..Settings::default() };
        store::save_settings(&crate::terms::acknowledged(s, false)).unwrap();
        // Learned after the node went on the network.
        store::save_route(&Route { local: Some(false), ..route("r", "shop.example", 3, 2) }).unwrap();
        let node = crate::testchain::node("autolist");
        assert!(tick(&node).await.is_empty());
        let v = view();
        assert!(matches!(v.blocked, Some(Blocked::NoSettlement { .. })), "{:?}", v.blocked);
        assert!(matches!(v.routes[0].standing, Waiting::Blocked { reason: Blocked::NoSettlement { .. } }));
        assert!(store::load_route("r").unwrap().listing.is_none());
        assert!(!home.join("autolist.json").exists(), "nothing was counted against the day");
        *STATE.locked() = State::default();
    }

    /// The node lists by itself on a local chain: the route most used first, a pass at a time, and no more than the
    /// day's cap however many are waiting. `cargo test -p unbrowse-node-app autolist -- --ignored` (needs Anvil).
    #[tokio::test]
    #[ignore = "needs Anvil"]
    async fn the_node_lists_what_it_uses_within_its_cap_on_a_local_chain() {
        let _one = crate::testchain::one_at_a_time().await;
        crate::testchain::home("autolist-anvil");
        let _env = crate::testchain::Env::set(&[("UNBROWSE_DEVNET_PORT", crate::testchain::free_port().to_string()), ("UNBROWSE_DEVNET_FORK", "none".into())]);
        let node = crate::testchain::node("autolist");
        node.chain.start().await.expect("the devnet");
        store::save_settings(&Settings { share_routes: ShareMode::Used, list_per_day: Some(3), peer_network: false, ..Settings::default() }).unwrap();
        for (id, passed, days) in [("light", 5, 1), ("heavy", 30, 6), ("middle", 9, 3), ("next", 7, 2), ("new", 1, 1)] {
            // Learned after the node goes on the network, below.
            store::save_route(&Route { local: Some(false), ..route(id, &format!("{id}.example"), passed, days) }).unwrap();
        }
        // Local while the owner keeps it off the network, and on it, not before they have seen what is shared. No
        // sign-in: the node is on the network with its own wallet (spec §86).
        assert!(tick(&node).await.is_empty(), "off the network");
        store::save_settings(&crate::terms::acknowledged(store::load_settings(), false)).unwrap();
        assert!(tick(&node).await.is_empty(), "not shown yet");
        assert!(matches!(view().routes[0].standing, Waiting::Preview | Waiting::Local { .. } | Waiting::BelowThreshold { .. }));
        previewed();
        assert_eq!(tick(&node).await, ["heavy", "middle"], "the most used first, PER_TICK a pass");
        assert_eq!(tick(&node).await, ["next"], "the day's cap of three");
        assert!(tick(&node).await.is_empty(), "the cap holds");
        let v = view();
        let at = |id: &str| v.routes.iter().find(|r| r.id == id).unwrap().standing.clone();
        assert_eq!(at("heavy"), Waiting::Listed);
        assert_eq!(at("light"), Waiting::CapReached { per_day: 3 });
        assert!(matches!(at("new"), Waiting::BelowThreshold { .. }));
        assert_eq!(v.listed_today, 3);
        // Turning one off keeps it off the network, and delists nothing (R2.14a): it stays listed.
        share_route(&node, "heavy".into(), false).await.unwrap();
        assert_eq!(store::load_route("heavy").unwrap().share, Some(false));
        assert!(store::load_route("heavy").unwrap().listing.unwrap().live, "turning sharing off delists nothing");
        // Delisting is its own signed withdrawal (R2.16).
        assert_eq!(delist_all(&node).await.unwrap().len(), 3);
        assert!(plan(&store::load_routes(), &store::load_settings(), SIGNED_IN).0 == ["light"], "only the one never listed waits");
        *STATE.locked() = State::default();
    }

    /// End-to-end on-chain lifecycle (`decide.delist-on-failure-and-backfill-listing`):
    /// 1. Pre-network routes stay local while off-network, then backfill & free-list on a $0 wallet as soon as
    ///    `accept_terms(false)` turns the network on (no 24h preview stall, and manual `list_route` works too).
    /// 2. Funding (`faucet` + `deposit`) launches and stakes coins for the already-live uncoined listings.
    /// 3. A real call failure auto-delists locally and on-chain (`spawn_delist_failed` and `withdraw_failed` safety net)
    ///    while keeping its route coin `trading` (`coin.no-expiry`) and holding standing at `Waiting::Failed`.
    /// 4. Manual `delist_route` keeps `Waiting::OptedOut`, while an auto-delisted route re-lists automatically once a
    ///    passing call clears `consecutive_failures`.
    /// `cargo test -p unbrowse-node-app pre_network_backfill_funding_coin_launch_failure_auto_delist_and_recovery_on_a_local_chain -- --ignored` (needs Anvil).
    #[tokio::test]
    #[ignore = "needs Anvil"]
    async fn pre_network_backfill_funding_coin_launch_failure_auto_delist_and_recovery_on_a_local_chain() {
        let _one = crate::testchain::one_at_a_time().await;
        crate::testchain::home("autolist-delist-backfill");
        let _env = crate::testchain::Env::set(&[("UNBROWSE_DEVNET_PORT", crate::testchain::free_port().to_string()), ("UNBROWSE_DEVNET_FORK", "none".into())]);
        let node = crate::testchain::node("autolist-delist-backfill");
        node.chain.start().await.expect("the devnet");
        *STATE.locked() = State::default();
        store::save_settings(&Settings { share_routes: ShareMode::Used, peer_network: false, share_previewed: false, terms_accepted: None, ..Settings::default() }).unwrap();

        Box::pin(verify_pre_network_backfill_and_external_funding_wake(&node)).await;
        Box::pin(verify_failure_auto_delist_and_relist_recovery(&node)).await;
        Box::pin(verify_below_threshold_and_delayed_delist_recovery(&node)).await;
        Box::pin(verify_unsettled_delist_mend_and_delete_guard(&node)).await;
        let new_entry = Box::pin(verify_redeploy_healed_graph_and_unsettled_relist(&node)).await;
        Box::pin(verify_unsettled_relist_and_lost_rpc_delist(&node, new_entry)).await;
        Box::pin(verify_sharing_mid_relist_failure_and_pending_delist(&node, new_entry)).await;
        Box::pin(verify_shared_content_entry_guard(&node)).await;
        Box::pin(verify_paused_first_publish_backfill(&node)).await;
        Box::pin(verify_superseded_pending_delist_and_orphan_sweep(&node)).await;
        Box::pin(verify_aborted_show_same_body_recovery(&node)).await;
        Box::pin(verify_late_auto_relist_sharing_off(&node)).await;
        Box::pin(verify_abort_crash_and_redeploy_pause_guards(&node)).await;
        Box::pin(verify_mid_relist_graph_repair_guard(&node)).await;
        Box::pin(verify_round14_replacement_unsettled_and_timeout_guards(&node)).await;
        Box::pin(verify_round15_shared_replace_and_presend_recovery(&node)).await;
        Box::pin(verify_round16_manual_relist_and_superseded_sweep_guards(&node)).await;
        *STATE.locked() = State::default();
    }

    async fn verify_pre_network_backfill_and_external_funding_wake(node: &std::sync::Arc<Node>) {
        // Routes learned while off the network (`local: Some(true)`).
        for (id, passed, days) in [("pre-net", 9, 3), ("manual", 7, 2), ("direct", 1, 1)] {
            store::save_route(&Route { local: Some(true), ..route(id, &format!("{id}.example"), passed, days) }).unwrap();
        }
        assert!(tick(node).await.is_empty(), "off the network: nothing lists");
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        assert_eq!(standing_of("pre-net"), Waiting::Local { signed_in: false });
        assert_eq!(standing_of("manual"), Waiting::Local { signed_in: false });

        // Accepting terms with keep_off=false skips the 24h preview stall and backfills pre-network routes on a $0 wallet.
        let s = crate::accept_terms(false).unwrap();
        assert!(s.share_previewed, "explicit network enable approves preview immediately");
        assert_eq!(tick(node).await, ["pre-net", "manual"], "pre-network routes backfill automatically without preview stall");
        let listed_direct = crate::list_route(node, "direct".into()).await.expect("manual list_route works for pre-network routes once online");
        assert!(listed_direct.listing.as_ref().is_some_and(|l| l.live));
        for id in ["pre-net", "manual", "direct"] {
            assert!(store::load_route(id).unwrap().listing.as_ref().is_some_and(|l| l.live), "{id} live locally");
        }
        let before_fund = crate::chain::coins::holdings(&node.chain, node.key().unwrap()).await.unwrap();
        assert!(before_fund.coins.is_empty(), "$0 wallet free-lists without launching coins yet");
        assert!(crate::chain::coins::launch_listed(&node.chain, node.key().unwrap()).await.unwrap().is_empty());
        assert!(
            crate::listing::pending_for_funds() || crate::chain::coins::waiting_for_funds(),
            "$0 wallet with free-listed routes arms external-funding watch"
        );

        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };

        // External on-chain funding (direct `chain::faucet`, bypassing `main::faucet`'s `FUNDED` notify) wakes
        // `wait_external_funding` promptly (<= 3s, not 60s), then credits rooted entries and launches + stakes coins.
        let balances_before = crate::chain::wallet_token_balances(&node.chain, node.key().unwrap()).await;
        assert!(balances_before.is_some());
        let node_watch = node.clone();
        let watcher = tokio::spawn(async move { crate::wait_external_funding(&node_watch, balances_before).await });
        crate::chain::faucet(&node.chain, node.key().unwrap(), 5000.0).await.expect("direct chain funding");
        tokio::time::timeout(std::time::Duration::from_secs(4), watcher)
            .await
            .expect("wait_external_funding woke within 4s on direct wallet transfer")
            .unwrap();
        // A transfer that ALREADY landed mid-pass (before `wait_external_funding` entered, relative to pass-start
        // balances) must wake immediately on tick 0 without waiting 60s.
        tokio::time::timeout(std::time::Duration::from_millis(500), crate::wait_external_funding(node, balances_before))
            .await
            .expect("mid-pass external transfer wakes wait_external_funding immediately");
        crate::deposit(node, 1.0).await.expect("deposit funds settlement");
        let launched = crate::chain::coins::launch_listed(&node.chain, node.key().unwrap()).await.expect("launch_listed");
        assert!(!launched.is_empty(), "funding launches coins for already-live listings");
        assert!(
            !crate::listing::pending_for_funds() && !crate::chain::coins::waiting_for_funds(),
            "funding watch disarms once all live listings are shown, coined, and staked"
        );
        for id in ["pre-net", "manual", "direct"] {
            assert!(
                crate::chain::entry_by_hash(&node.chain, entry_id_of(id)).await.unwrap().is_some_and(|(_, e)| e.live),
                "{id} live on-chain"
            );
        }
        let after_fund = crate::chain::coins::holdings(&node.chain, node.key().unwrap()).await.unwrap();
        for id in ["pre-net", "manual"] {
            let h = after_fund.coins.iter().find(|c| c.route_id.as_deref() == Some(id)).expect("coin holding for live listing");
            assert_eq!(h.state, "trading", "{id} coin launched into trading");
            assert!(!h.lots.is_empty(), "{id} launch coins staked");
        }
    }

    async fn verify_failure_auto_delist_and_relist_recovery(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        // Real call failure on `pre-net` auto-delists locally and on-chain while leaving its route coin trading (`coin.no-expiry`).
        let pre_live = store::load_route("pre-net").unwrap();
        let failed = crate::run::CallResult {
            ok: false,
            ms: 25,
            data: None,
            error: Some("HTTP 500 upstream broken".into()),
            possible_commit: false,
            retry: None,
            truncated: None,
            refused: None,
            rate_limited: None,
            variant: None,
            fields: None,
            more: None,
            browser: false,
            fell_back: Vec::new(),
            unheld: None,
            learned_again: None,
            records: None,
            failure_stands: false,
            whole: None,
            issued_cookies: Vec::new(),
        };
        assert!(spawn_delist_failed(node, &pre_live, &failed));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while store::load_route("pre-net").unwrap().listing.as_ref().is_some_and(|l| l.live) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for background auto-delist");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let pre_after = store::load_route("pre-net").unwrap();
        assert!(!pre_after.listing.as_ref().unwrap().live, "auto-delisted locally");
        assert!(pre_after.auto_delisted_failure, "marked auto_delisted_failure");
        assert_eq!(pre_after.share, None, "owner share preference preserved");
        assert!(pre_after.stats.consecutive_failures >= 1);
        assert!(!crate::share::listed_today(&pre_after), "stopped serving immediately");
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("pre-net")).await.unwrap().unwrap().1.live, "auto-delisted on-chain");
        assert!(matches!(standing_of("pre-net"), Waiting::Failed { .. }), "standing shows Failed: {:?}", standing_of("pre-net"));
        let coin_after = crate::chain::coins::holdings(&node.chain, node.key().unwrap()).await.unwrap();
        let pre_coin = coin_after.coins.iter().find(|c| c.route_id.as_deref() == Some("pre-net")).unwrap();
        assert_eq!(pre_coin.state, "trading", "route coin stays trading after delist (coin.no-expiry)");

        // Safety-net pass (`withdraw_failed` inside `tick`) also delists a live route marked failing without spawn.
        store::update_route("direct", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 503".into());
        })
        .unwrap();
        assert!(tick(node).await.is_empty(), "neither pre-net nor direct re-lists while failing");
        assert!(!store::load_route("direct").unwrap().listing.as_ref().unwrap().live, "withdraw_failed delisted direct locally");
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("direct")).await.unwrap().unwrap().1.live, "withdraw_failed delisted direct on-chain");

        // Manual delist on `manual` sets OptedOut and never auto-relists.
        crate::delist_route(node, "manual".into()).await.unwrap();
        let man_after = store::load_route("manual").unwrap();
        assert_eq!(man_after.share, Some(false));
        assert!(!man_after.auto_delisted_failure);
        assert_eq!(standing_of("manual"), Waiting::OptedOut);
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("manual")).await.unwrap().unwrap().1.live);

        // Direct `list_route` refuses a failing route (`consecutive_failures > 0`) before publishing or crediting.
        let fail_list_err = crate::list_route(node, "pre-net".into()).await.unwrap_err();
        assert!(fail_list_err.starts_with(crate::LIST_REFUSED_FAILING_PREFIX), "unexpected error: {fail_list_err}");
        assert!(!store::load_route("pre-net").unwrap().listing.as_ref().unwrap().live);
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("pre-net")).await.unwrap().unwrap().1.live);

        // Passing call on `pre-net` clears consecutive_failures and restores auto-relist eligibility (while manual stays OptedOut).
        store::update_route("pre-net", |r| r.stats.passed_at(store::now())).unwrap();
        assert_eq!(standing_of("pre-net"), Waiting::Queued);

        // A failed relist inside `list_route` (here `EntryStep::Theirs` via another contributor's funded node against
        // the same Anvil deployment) returns an error BEFORE mutating local state: `live` stays false AND
        // `auto_delisted_failure` stays true so the real owner node still sees it as eligible, never permanent OptedOut!
        let other = crate::testchain::node("other-lister");
        *other.chain.deployment.locked() = node.chain.deployment.locked().clone();
        crate::faucet(&other, 100.0).await.expect("faucet funds other lister on devnet");
        let relist_err = crate::list_route(&other, "pre-net".into()).await.unwrap_err();
        assert!(relist_err.contains("another contributor's"), "expected EntryStep::Theirs error, got: {relist_err}");
        let pre_after_failed_relist = store::load_route("pre-net").unwrap();
        assert!(!pre_after_failed_relist.listing.as_ref().unwrap().live, "live stays false after failed relist");
        assert!(pre_after_failed_relist.auto_delisted_failure, "auto_delisted_failure preserved after failed relist");
        assert_eq!(plan(&[pre_after_failed_relist], &store::load_settings(), SIGNED_IN).0, ["pre-net"], "planner still treats route as eligible, not OptedOut");
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("pre-net")).await.unwrap().unwrap().1.live);

        // Likewise for a previously UNLISTED route (`listing: None`) whose body is already credited on chain to
        // another contributor (`EntryStep::Theirs`): `list_route` must restore `prev_listing` (`None`) so it is NOT
        // left falsely marked `live: true` (allowing `delete_route` cleanly without demanding an impossible delist).
        let mut copy_theirs = store::load_route("pre-net").unwrap();
        copy_theirs.id = "copy-theirs".into();
        copy_theirs.listing = None;
        copy_theirs.auto_delisted_failure = false;
        store::save_route(&copy_theirs).unwrap();
        let copy_err = crate::list_route(&other, "copy-theirs".into()).await.unwrap_err();
        assert!(copy_err.contains("another contributor's"), "expected EntryStep::Theirs for unlisted duplicate, got: {copy_err}");
        let copy_after = store::load_route("copy-theirs").unwrap();
        assert!(copy_after.listing.is_none(), "EntryStep::Theirs on previously unlisted route restores listing=None");
        assert_ne!(standing_of("copy-theirs"), Waiting::Listed, "rejected duplicate is not reported as Listed");
        crate::delete_route("copy-theirs".into()).expect("rejected unlisted duplicate deletes cleanly without delist");

        // The real owner node retries via `tick` and succeeds on-chain.
        assert_eq!(tick(node).await, ["pre-net"], "recovered route auto-relists while manual stays OptedOut and direct stays Failed");
        let pre_relisted = store::load_route("pre-net").unwrap();
        assert!(pre_relisted.listing.as_ref().unwrap().live, "re-listed locally");
        assert!(!pre_relisted.auto_delisted_failure, "flag cleared once re-listed");
        assert!(crate::chain::entry_by_hash(&node.chain, entry_id_of("pre-net")).await.unwrap().unwrap().1.live, "re-listed on-chain");
        assert_eq!(standing_of("manual"), Waiting::OptedOut);
        assert!(matches!(standing_of("direct"), Waiting::Failed { .. }));
    }

    async fn verify_below_threshold_and_delayed_delist_recovery(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        // Also verify recovery works even when an explicit daily new-listing cap is already full (`list_per_day = Some(1)`,
        // `listed_today >= 1`), without burning an extra daily cap slot.
        let mut capped = store::load_settings();
        let prev_cap = capped.list_per_day;
        capped.list_per_day = Some(1);
        store::save_settings(&capped).unwrap();
        let listed_before = today().unwrap().listed;
        assert!(listed_before >= 1, "daily cap of 1 is already full");
        store::update_route("direct", |r| r.stats.passed_at(store::now())).unwrap();
        assert_eq!(store::load_route("direct").unwrap().stats.passed, 2);
        assert_eq!(standing_of("direct"), Waiting::Queued, "below-threshold recovered route queues even under a full daily cap");
        assert_eq!(tick(node).await, ["direct"], "direct auto-relists on its very next pass even under a full daily cap");
        assert_eq!(today().unwrap().listed, listed_before, "failure recovery does not consume a daily new-listing slot");
        capped.list_per_day = prev_cap;
        store::save_settings(&capped).unwrap();
        assert!(store::load_route("direct").unwrap().listing.as_ref().unwrap().live, "direct live locally");
        assert!(!store::load_route("direct").unwrap().auto_delisted_failure);
        assert!(crate::chain::entry_by_hash(&node.chain, entry_id_of("direct")).await.unwrap().unwrap().1.live, "direct live on-chain");

        // Delayed on-chain withdrawal confirmation race: hold `delistEntry` in Anvil's mempool while a passing call
        // clears `consecutive_failures`, then resume mining. `delist_route_for` must restore the route live locally
        // and on-chain immediately once the stale withdrawal confirms, without waiting for the 60s periodic poll.
        store::update_route("direct", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 500".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_delist = node.clone();
        let delist_task = tokio::spawn(async move { crate::delist_route_for(&node_for_delist, "direct".into(), false).await });
        let pool_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            let has_pending = pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty());
            if has_pending {
                break;
            }
            assert!(tokio::time::Instant::now() < pool_deadline, "timed out waiting for pending delistEntry tx in mempool");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Passing call lands before `delistEntry` is mined.
        store::update_route("direct", |r| r.stats.passed_at(store::now())).unwrap();
        assert_eq!(store::load_route("direct").unwrap().stats.consecutive_failures, 0);
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let finished = delist_task.await.unwrap().expect("delayed delist task finishes cleanly");
        assert!(finished.listing.as_ref().unwrap().live, "in-flight recovery restores listing locally immediately");
        assert!(!finished.auto_delisted_failure, "auto_delisted_failure cleared after inline relist");
        let direct_final = store::load_route("direct").unwrap();
        assert!(direct_final.listing.as_ref().unwrap().live, "persisted live locally");
        assert_eq!(standing_of("direct"), Waiting::Listed, "standing stays Listed without 60s poll gap");
        assert!(crate::chain::entry_by_hash(&node.chain, entry_id_of("direct")).await.unwrap().unwrap().1.live, "restored live on-chain immediately");
    }

    async fn verify_unsettled_delist_mend_and_delete_guard(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };

        // Unsettled late withdrawal + intervening `mend_listings`: a timed-out `delistEntry` leaves
        // `auto_delisted_failure = true` while `l.live = true`. If a passing call clears `consecutive_failures = 0`
        // and `mend_listings` runs before the tx mines (`Mend::Nothing`), it MUST NOT clear `auto_delisted_failure`,
        // so when the late `delistEntry` actually lands on-chain, the next `mend_listings` (`Mend::MarkDelisted`)
        // marks `live = false` and keeps `standing == Waiting::Queued` rather than permanent `OptedOut`.
        store::update_route("direct", |r| {
            r.auto_delisted_failure = true;
            r.stats.consecutive_failures = 0;
        })
        .unwrap();
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        let after_nothing = store::load_route("direct").unwrap();
        assert!(after_nothing.listing.as_ref().unwrap().live, "still live on-chain before late delist lands");
        assert!(after_nothing.auto_delisted_failure, "Mend::Nothing preserves unsettled auto_delisted_failure intent");

        // Now the late `delistEntry` lands on chain directly.
        crate::chain::delist_entry(&node.chain, node.key().unwrap(), entry_id_of("direct"), &after_nothing.what)
            .await
            .expect("late delistEntry lands on chain");
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        let after_late = store::load_route("direct").unwrap();
        assert!(!after_late.listing.as_ref().unwrap().live, "mend_listings marks late withdrawal not live");
        assert!(after_late.auto_delisted_failure, "late withdrawal keeps auto_delisted_failure = true");
        assert_eq!(standing_of("direct"), Waiting::Queued, "recovered route stays Queued, never permanent OptedOut");

        // Inline recovery deletion guard: while `listing::begin_publish` is held during inline relist, `try_delete`
        // refuses deletion even though `l.live` is temporarily `false`, preventing orphaned live on-chain entries.
        let _guard = crate::listing::begin_publish("direct");
        let del_err = crate::listing::try_delete("direct", || Ok(())).unwrap_err();
        assert!(del_err.contains("delist it first"), "inline recovery publishing guard blocks concurrent delete: {del_err}");
        drop(_guard);

        // Manual delist of a queued recovery (`share = Some(false)`, `auto_delisted_failure = false`): even if `plan`
        // had already queued `"direct"` earlier in a pass, both `list_route_auto` and `tick` refuse to put it back on
        // chain so a queued recovery can never undo an owner's manual delist.
        crate::delist_route(node, "direct".into()).await.expect("manual delist on queued recovery");
        let direct_opted_out = store::load_route("direct").unwrap();
        assert_eq!(direct_opted_out.share, Some(false));
        assert!(!direct_opted_out.auto_delisted_failure);
        let auto_err = crate::list_route_auto(node, "direct".into()).await.unwrap_err();
        assert!(auto_err.starts_with(crate::LIST_REFUSED_OPTED_OUT_PREFIX), "list_route_auto refuses opted-out route: {auto_err}");
        assert!(tick(node).await.is_empty(), "tick skips manually delisted route");
        assert_eq!(standing_of("direct"), Waiting::OptedOut);
        assert!(!store::load_route("direct").unwrap().listing.as_ref().unwrap().live, "manual delist stays off locally");
        assert!(!crate::chain::entry_by_hash(&node.chain, entry_id_of("direct")).await.unwrap().unwrap().1.live, "manual delist stays off on chain");
    }

    async fn verify_redeploy_healed_graph_and_unsettled_relist(node: &std::sync::Arc<Node>) -> alloy::primitives::FixedBytes<32> {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };

        // 1. Redeploy backfill: a route carrying a stale `live: true` listing marker from a previous contract
        // deployment (absent from the current deployment's book) must pass `tick`'s per-route `listed_here` + `plan`
        // recheck and list afresh under the current deployment.
        let mut stale = route("redeploy", "redeploy.example", 6, 2);
        stale.listing = Some(store::Listing {
            entry_id: format!("{:#x}", alloy::primitives::FixedBytes::<32>::repeat_byte(0x11)),
            tx: "0xold".into(),
            listed_at: 1,
            live: true,
        });
        store::save_route(&stale).unwrap();
        assert_eq!(tick(node).await, ["redeploy"], "redeployed deployment backfills stale-marker route");
        let old_entry = entry_id_of("redeploy");
        assert_ne!(old_entry, alloy::primitives::FixedBytes::<32>::repeat_byte(0x11));
        assert!(crate::chain::entry_by_hash(&node.chain, old_entry).await.unwrap().unwrap().1.live);

        // 2. Unsettled vs definitive `relistEntry` errors: an unsettled timeout marks `live = true` (blocking
        // `delete_route` from orphaning a live chain entry while preserving `auto_delisted_failure`), whereas a
        // definitive error restores `prev_listing` cleanly.
        let prev_delisted = Some(store::Listing {
            entry_id: format!("{old_entry:#x}"),
            tx: String::new(),
            listed_at: store::now(),
            live: false,
        });
        store::update_route("redeploy", |r| {
            r.listing = prev_delisted.clone();
            r.auto_delisted_failure = true;
        })
        .unwrap();
        let unsettled_err = crate::rpc::unsettled_error("relistEntry", "receipt timeout");
        crate::record_relist_error("redeploy", prev_delisted.clone(), &format!("{old_entry:#x}"), &unsettled_err, true);
        let after_unsettled = store::load_route("redeploy").unwrap();
        assert!(after_unsettled.listing.as_ref().unwrap().live, "unsettled relist keeps live=true to block delete");
        assert!(after_unsettled.auto_delisted_failure, "unsettled relist preserves auto_delisted_failure");
        assert!(crate::delete_route("redeploy".into()).is_err(), "delete_route refuses route with unsettled relist");
        crate::record_relist_error("redeploy", prev_delisted, &format!("{old_entry:#x}"), "listing budget reached", true);
        let after_definitive = store::load_route("redeploy").unwrap();
        assert!(!after_definitive.listing.as_ref().unwrap().live, "definitive relist error restores live=false");
        assert!(after_definitive.auto_delisted_failure, "definitive relist error preserves auto_delisted_failure");
        let _ = crate::chain::clear_pending_delist(old_entry);
        // Restore local live marker matching chain before testing inline healed-graph recovery.
        store::update_route("redeploy", |r| {
            r.auto_delisted_failure = false;
            if let Some(l) = r.listing.as_mut() {
                l.live = true;
            }
        })
        .unwrap();

        // 3. Healed graph during delayed `delistEntry`: when a passing call repairs the route's graph while the old
        // broken body's `delistEntry` is confirming, inline recovery MUST NOT reactivate the old entry on chain; it
        // leaves the old entry delisted and lets `tick` publish the new repaired recipe body.
        store::update_route("redeploy", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 500".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_healed = node.clone();
        let delist_task = tokio::spawn(async move { crate::delist_route_for(&node_for_healed, "redeploy".into(), false).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for pending delistEntry");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Heal the graph (new path -> new compiled recipe hash) and record a passing call while delistEntry is pending.
        store::update_route("redeploy", |r| {
            r.graph.steps[0].url = "https://redeploy.example/api/v2/items?q={q}".into();
            r.stats.passed_at(store::now());
        })
        .unwrap();
        assert!(!crate::can_restore_in_flight(node, &store::load_route("redeploy").unwrap(), Some(old_entry)));
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let finished = delist_task.await.unwrap().expect("healed delist completes");
        assert!(!finished.listing.as_ref().unwrap().live, "healed route skips old-body inline relist");
        assert!(finished.auto_delisted_failure, "healed route stays queued to publish repaired body");
        assert!(!crate::chain::entry_by_hash(&node.chain, old_entry).await.unwrap().unwrap().1.live, "old broken body stays delisted on chain");
        assert_eq!(standing_of("redeploy"), Waiting::Queued);
        assert_eq!(tick(node).await, ["redeploy"], "tick publishes repaired recipe body");
        let new_entry = entry_id_of("redeploy");
        assert_ne!(new_entry, old_entry, "repaired graph publishes a distinct entry ID");
        assert!(crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live, "repaired body is live on chain");
        assert!(!crate::chain::entry_by_hash(&node.chain, old_entry).await.unwrap().unwrap().1.live, "old broken body remains delisted on chain");

        // 4. Opt-out (`share = Some(false)`) arriving while inline `relistEntry` is awaiting the chain:
        // `share_route(false)` serializes on `BOOK`, and even an out-of-process disk write setting `share = Some(false)`
        // while `relistEntry` is pending in mempool causes `delist_route_for` to re-withdraw the entry instead of
        // reviving an opted-out route.
        store::update_route("redeploy", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 503".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_opt = node.clone();
        let delist_opt = tokio::spawn(async move { crate::delist_route_for(&node_for_opt, "redeploy".into(), false).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for delistEntry tx");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Passing call arrives before `delistEntry` mines, so mining `delistEntry` triggers inline `relistEntry`.
        store::update_route("redeploy", |r| r.stats.passed_at(store::now())).unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        // Wait for inline `relistEntry` tx to enter the mempool while automine is still off.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for inline relistEntry tx");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(crate::chain::has_pending_show(new_entry), "broadcast relistEntry persists pending listing write while unmined");
        // Owner turns sharing off on disk (e.g. CLI) while inline `relistEntry` is awaiting the chain.
        store::update_route("redeploy", |r| {
            r.share = Some(false);
            r.auto_delisted_failure = false;
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let _ = delist_opt.await.unwrap().expect("delist finishes cleanly after re-withdrawing opted-out relist");
        assert!(!crate::chain::has_pending_show(new_entry), "settled relistEntry clears pending listing write");
        let final_opt = store::load_route("redeploy").unwrap();
        assert_eq!(final_opt.share, Some(false));
        assert!(!final_opt.listing.as_ref().unwrap().live, "opted-out route must not be revived locally");
        assert!(!crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live, "opted-out route re-withdrawn on chain");
        assert_eq!(standing_of("redeploy"), Waiting::OptedOut);

        // 5. Automatic recovery with a changed recipe after `share == Some(false)` MUST refuse under `BOOK` inside
        // `listing::publish_held` before writing a new book entry or flipping `live: true`.
        store::update_route("redeploy", |r| {
            r.graph.steps[0].url = "https://redeploy.example/api/v3/items?q={q}".into();
            r.share = Some(false);
        })
        .unwrap();
        let book_len_before = crate::listing::load_book(&node.chain).listings.len();
        let body_v3 = recipe::of_route(&store::load_route("redeploy").unwrap()).unwrap();
        let err = crate::listing::publish_held(
            &node.chain,
            node.key().unwrap(),
            crate::listing::PublishArgs {
                name: &node.info.name,
                route_id: "redeploy",
                description: "redeploy v3",
                recipe: &body_v3,
                fee: crate::STARTING_FEE,
                again: true,
                automatic: true,
            },
        )
        .await
        .expect_err("publish_held(automatic=true) must refuse opted-out route");
        assert!(err.starts_with(crate::LIST_REFUSED_OPTED_OUT_PREFIX), "{err}");
        assert_eq!(crate::listing::load_book(&node.chain).listings.len(), book_len_before, "opted-out auto publish must not append to book");
        assert!(!store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live, "opted-out auto publish must not flip live=true");

        // 6. Pending unsettled `relistEntry` blocks BOTH `mend_listings` (never clears `live: true` while the tx can
        // still mine) AND `delete_route` (even if `live` were false after a crash before updating the marker).
        store::update_route("redeploy", |r| {
            r.auto_delisted_failure = true;
            if let Some(l) = r.listing.as_mut() {
                l.live = true;
            }
        })
        .unwrap();
        let signer_addr = crate::chain::owner_address(node.key().unwrap()).unwrap();
        let pending_tx = alloy::primitives::FixedBytes::repeat_byte(0x99);
        crate::chain::note_pending_show_for_test(new_entry, signer_addr, 999, pending_tx);
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        assert!(
            store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live,
            "mend_listings must not clear live=true while a pending relistEntry has not settled"
        );
        assert!(crate::delete_route("redeploy".into()).is_err(), "delete_route blocks live pending relist");
        // Even if the local marker were `live: false` (e.g. crash between signing and updating route.json),
        // `delete_route` still refuses while `has_pending_show` is true.
        store::update_route("redeploy", |r| {
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        assert!(crate::delete_route("redeploy".into()).is_err(), "delete_route blocks even live=false while pending relist is unsettled");
        // Once the pending tx is released/settled, `mend_listings` reconciles `live = false` normally.
        store::update_route("redeploy", |r| {
            if let Some(l) = r.listing.as_mut() {
                l.live = true;
            }
        })
        .unwrap();
        crate::chain::release_pending_show_by_key(&format!("listing-show {new_entry:#x}")).unwrap();
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        assert!(
            !store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live,
            "mend_listings reconciles live=false once pending relist settles"
        );
        new_entry
    }

    async fn verify_unsettled_relist_and_lost_rpc_delist(
        node: &std::sync::Arc<Node>,
        new_entry: alloy::primitives::FixedBytes<32>,
    ) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;

        // 7. Unsettled inline `relistEntry` when global sharing turns OFF mid-flight (`share = None`):
        // `apply_unsettled_inline_relist` MUST keep `live = false` (never serving), `delete_route` still refuses via
        // `has_pending_show`, and once the late `relistEntry` mines on chain, `mend_listings` (`Mend::Delist`)
        // withdraws it on chain automatically.
        store::update_route("redeploy", |r| {
            r.graph.steps[0].url = "https://redeploy.example/api/v2/items?q={q}".into();
            r.share = None;
            r.auto_delisted_failure = true;
            r.stats.consecutive_failures = 0;
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        let mut s_all = store::load_settings();
        s_all.share_routes = ShareMode::All;
        store::save_settings(&s_all).unwrap();
        // Broadcast a real unmined `relistEntry` on Anvil (automine paused) so `PendingShow` is persisted.
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_relist = node.clone();
        let late_relist = tokio::spawn(async move {
            crate::chain::relist_entry(&node_for_relist.chain, node_for_relist.key().unwrap(), new_entry, "redeploy").await
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !crate::chain::has_pending_show(new_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for pending relistEntry");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Owner turns global sharing OFF while the inline `relistEntry` is unsettled.
        let mut s_off = store::load_settings();
        s_off.share_routes = ShareMode::Off;
        store::save_settings(&s_off).unwrap();
        assert!(
            crate::apply_unsettled_inline_relist(node, "redeploy", Some(new_entry)).is_none(),
            "unsettled inline relist must abort when global sharing is off for share=None route"
        );
        assert!(!store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live, "aborted unsettled relist stays live=false");
        assert!(crate::delete_route("redeploy".into()).is_err(), "pending relist still blocks delete_route");
        // Also verify `record_relist_error(..., automatic=true)` respects global sharing off.
        let unsettled_msg = crate::rpc::unsettled_error("relisting", "timeout");
        crate::record_relist_error("redeploy", store::load_route("redeploy").unwrap().listing, &format!("{new_entry:#x}"), &unsettled_msg, true);
        assert!(!store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live, "automatic unsettled relist keeps live=false when global sharing off");
        // Mine the late `relistEntry` on Anvil (so chain becomes `live = true`, while local stayed `live = false`).
        // Re-record `PendingShow` if `late_relist` clears it on receipt, or wait for `late_relist` to mine so chain
        // is `live = true`, then verify `mend_listings` (`Mend::Delist`) withdraws the late relist on chain!
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        late_relist.await.unwrap().expect("late relist mines on chain");
        assert!(crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live, "late relist is live on chain before mend");
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live,
            "mend_listings withdraws late relist on chain once local stayed live=false"
        );
        assert!(!store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live);

        // 8. Lost RPC HTTP response after `delistEntry` bytes reach the RPC (`!rpc::unsettled`):
        // `delist_entry_notifying` persists `auto_delisted_failure = true` in `on_signed` right before broadcast and
        // never clears it on post-sign transport error, so if a passing call clears `consecutive_failures` and the tx
        // lands on chain, `mend_listings` reconciles as recoverable (`Waiting::Queued`), NEVER permanent `OptedOut`.
        let anvil_port = crate::chain::url().port().unwrap();
        store::save_settings(&s_all).unwrap();
        crate::chain::relist_entry(&node.chain, node.key().unwrap(), new_entry, "redeploy").await.unwrap();
        store::update_route("redeploy", |r| {
            r.share = None;
            r.auto_delisted_failure = false;
            r.stats.consecutive_failures = 1;
            if let Some(l) = r.listing.as_mut() {
                l.live = true;
            }
        })
        .unwrap();
        let _ = crate::chain::clear_pending_delist(new_entry);
        // Contrast 8a: a pre-sign failure (unreachable RPC before `on_signed` runs) leaves `auto_delisted_failure = false`.
        {
            let dead_port = crate::testchain::free_port();
            std::env::set_var("UNBROWSE_DEVNET_PORT", dead_port.to_string());
            let pre_err = crate::delist_route_for(node, "redeploy".into(), false).await;
            std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
            assert!(pre_err.is_err());
            assert!(!store::load_route("redeploy").unwrap().auto_delisted_failure, "pre-sign error never sets auto_delisted_failure");
        }
        // 8b: Proxy forwards `eth_sendRawTransaction` to Anvil (so Anvil accepts & mines `delistEntry`), then drops
        // the response with 502 so `send_raw_transaction` returns `not_sent` (`!rpc::unsettled`).
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let proxy_app = axum::Router::new().fallback(move |body: axum::body::Bytes| async move {
            use axum::response::IntoResponse as _;
            let is_send_raw = std::str::from_utf8(&body).is_ok_and(|s| s.contains("eth_sendRawTransaction"));
            let client = reqwest::Client::new();
            let resp = client
                .post(format!("http://127.0.0.1:{anvil_port}/"))
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap();
            let bytes = resp.bytes().await.unwrap();
            if is_send_raw {
                assert!(
                    std::str::from_utf8(&bytes).is_ok_and(|s| s.contains("\"result\"")),
                    "Anvil must accept eth_sendRawTransaction before proxy drops response: {}",
                    String::from_utf8_lossy(&bytes)
                );
                // Anvil accepted the signed `delistEntry`, but the HTTP response back to the node is lost.
                (axum::http::StatusCode::BAD_GATEWAY, axum::body::Bytes::from_static(b"connection reset")).into_response()
            } else {
                ([(axum::http::header::CONTENT_TYPE, "application/json")], bytes).into_response()
            }
        });
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(proxy_listener, proxy_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", proxy_port.to_string());
        let proxy_res = crate::delist_route_for(node, "redeploy".into(), false).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        proxy_task.abort();
        let err = proxy_res.expect_err("lost RPC response surfaces as submission error");
        assert!(!crate::rpc::unsettled(&err), "lost send_raw_transaction response returns not_sent, not unsettled: {err}");
        assert!(
            store::load_route("redeploy").unwrap().auto_delisted_failure,
            "post-sign lost RPC response MUST preserve auto_delisted_failure=true"
        );
        // Simulate a passing call clearing `consecutive_failures` before the mined `delistEntry` reconciles.
        store::update_route("redeploy", |r| r.stats.consecutive_failures = 0).unwrap();
        // Wait for Anvil's miner to finish committing the accepted `delistEntry` tx.
        let mine_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live {
            assert!(tokio::time::Instant::now() < mine_deadline, "delistEntry actually landed on Anvil");
            let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        *crate::MENDED.locked() = None;
        crate::mend_listings(node).await;
        let reconciled = store::load_route("redeploy").unwrap();
        assert!(!reconciled.listing.as_ref().unwrap().live, "mend_listings marks route not live");
        assert!(reconciled.auto_delisted_failure, "auto_delisted_failure preserved through mend_listings");
        assert_eq!(standing_of("redeploy"), Waiting::Queued, "route stays recoverable, never permanent OptedOut");
    }

    async fn verify_sharing_mid_relist_failure_and_pending_delist(
        node: &std::sync::Arc<Node>,
        new_entry: alloy::primitives::FixedBytes<32>,
    ) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let s_all = store::load_settings();

        // 9. `listing::publish_held(automatic=true)` must refuse global `ShareMode::Off`, excluded host, and
        // off-network settings under `BOOK` before mutating the book or route marker (not only `share == Some(false)`).
        let mut route_v4 = store::load_route("redeploy").unwrap();
        route_v4.graph.steps[0].url = "https://redeploy.example/api/v4/items?q={q}".into();
        let body_v4 = recipe::of_route(&route_v4).unwrap();
        let book_len_before = crate::listing::load_book(&node.chain).listings.len();
        for (label, mutated) in [
            ("global share off", Settings { share_routes: ShareMode::Off, ..s_all.clone() }),
            ("excluded host", Settings { excluded: vec!["redeploy.example".into()], ..s_all.clone() }),
            ("peer network off", Settings { peer_network: false, ..s_all.clone() }),
        ] {
            store::save_settings(&mutated).unwrap();
            let err = crate::listing::publish_held(
                &node.chain,
                node.key().unwrap(),
                crate::listing::PublishArgs {
                    name: &node.info.name,
                    route_id: "redeploy",
                    description: "redeploy v4",
                    recipe: &body_v4,
                    fee: crate::STARTING_FEE,
                    again: true,
                    automatic: true,
                },
            )
            .await
            .expect_err(&format!("publish_held(automatic=true) must refuse when {label}"));
            assert!(err.starts_with(crate::LIST_REFUSED_OPTED_OUT_PREFIX), "{label}: {err}");
            assert_eq!(crate::listing::load_book(&node.chain).listings.len(), book_len_before, "{label}: book untouched");
            assert!(!store::load_route("redeploy").unwrap().listing.as_ref().unwrap().live, "{label}: marker stays not live");
        }
        store::save_settings(&s_all).unwrap();

        // 10. Call failure arriving while `list_route_auto` awaits `relistEntry` confirmation on chain (when local
        // `live` is still `false` so `auto_delist_reason` does not fire): `list_route_with` MUST re-check
        // `consecutive_failures` after `relistEntry` confirms, abort recovery, immediately withdraw on chain, and
        // preserve `auto_delisted_failure = true` with `live = false`.
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_mid_fail = node.clone();
        let relist_task = tokio::spawn(async move { crate::list_route_auto(&node_for_mid_fail, "redeploy".into()).await });
        // `publish_held` posts a fresh root tx first (without `PendingShow`), then `relistEntry` persists `PendingShow`
        // BEFORE broadcasting. Mine only the root tx so `relistEntry` itself stays paused in Anvil's mempool while the
        // call failure is recorded.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !crate::chain::has_pending_show(new_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for relistEntry PendingShow");
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty())
                && !crate::chain::has_pending_show(new_entry)
            {
                let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for relistEntry in mempool");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        store::update_route("redeploy", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 502".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let mid_err = relist_task.await.unwrap().expect_err("mid-relist failure must abort list_route_auto");
        assert!(mid_err.starts_with(crate::LIST_REFUSED_MID_PUBLISH_PREFIX), "mid-relist error prefix: {mid_err}");
        let after_mid_fail = store::load_route("redeploy").unwrap();
        assert!(!after_mid_fail.listing.as_ref().unwrap().live, "aborted relist stays live=false locally");
        assert!(after_mid_fail.auto_delisted_failure, "aborted failing relist preserves auto_delisted_failure");
        assert!(!crate::chain::has_pending_delist(new_entry), "successful corrective delist clears pending_delist");
        assert!(
            !crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live,
            "mid-relist failure immediately withdraws entry on chain"
        );
        assert!(matches!(standing_of("redeploy"), Waiting::Failed { .. }));

        // 11. Confirmed `relistEntry` crash guard (both pre-receipt and post-receipt): `chain::relist_entry` persists
        // `needs_delist = true` BEFORE broadcast (`note_pending_relist`), so even if the node crashes before processing
        // its receipt and `settle_pending_show` clears the tx on restart while corrective delist fails (e.g. RPC/gas
        // error), `has_pending_delist` stays true, blocking `delete_route` AND waking `mend_listings` immediately
        // without waiting `MEND_EVERY` before allowing `delete_route`.
        let relist_tx_hex = crate::chain::relist_entry(&node.chain, node.key().unwrap(), new_entry, "redeploy").await.unwrap();
        assert!(crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live);
        store::update_route("redeploy", |r| {
            r.share = Some(false);
            r.auto_delisted_failure = false;
            r.stats.consecutive_failures = 0;
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        assert!(
            crate::chain::has_pending_delist(new_entry),
            "confirmed relist_entry retains pending_delist guard until caller saves local state"
        );
        assert!(!crate::chain::has_pending_show(new_entry));
        // Simulate crash-before-receipt -> restart: record `note_pending_relist_for_test` with the real mined tx hash,
        // settle it via `settle_pending_show` (as `mend_listings` does on restart), and prove `needs_delist` survives!
        let signer_addr = crate::chain::owner_address(node.key().unwrap()).unwrap();
        let relist_tx: alloy::primitives::FixedBytes<32> = relist_tx_hex.parse().unwrap();
        crate::chain::note_pending_relist_for_test(new_entry, signer_addr, 0, relist_tx);
        assert!(crate::chain::has_pending_show(new_entry) && crate::chain::has_pending_delist(new_entry));
        crate::chain::settle_pending_show(&node.chain, new_entry).await.expect("landed relist settles on restart");
        assert!(!crate::chain::has_pending_show(new_entry), "settled relist clears PendingShow tx");
        assert!(crate::chain::has_pending_delist(new_entry), "settled relist preserves needs_delist across restart");
        assert!(
            crate::delete_route("redeploy".into()).is_err(),
            "pending_delist blocks delete_route even after settle_pending_show clears PendingShow"
        );
        // Keep `MENDED` fresh (`< MEND_EVERY`) to prove `any_pending_delists()` bypasses the 10-minute throttle.
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        crate::mend_listings(node).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, new_entry).await.unwrap().unwrap().1.live,
            "mend_listings withdraws pending_delist entry immediately without waiting MEND_EVERY"
        );
        assert!(!crate::chain::has_pending_delist(new_entry), "pending_delist cleared once withdrawn on chain");
        assert!(!crate::chain::any_pending_delists());
        crate::delete_route("redeploy".into()).expect("delete_route succeeds once mend_listings withdraws entry");
    }

    async fn verify_shared_content_entry_guard(node: &std::sync::Arc<Node>) {
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 12. Shared content entry: if `shared-a` is live and byte-identical `shared-b` aborts mid-publish (or stays
        // `live = false` during `mend_listings`), neither `withdraw_aborted_list` nor `mend_listings` may delist the
        // shared on-chain entry owned by `shared-a`.
        let mut shared_a = route("shared-a", "shared-entry.example", 6, 2);
        shared_a.graph.steps[0].url = "https://shared-entry.example/api/items?q={q}".into();
        let mut shared_b = route("shared-b", "shared-entry.example", 6, 2);
        shared_b.graph.steps[0].url = "https://shared-entry.example/api/items?q={q}".into();
        store::save_route(&shared_a).unwrap();
        Box::pin(crate::list_route(node, "shared-a".into())).await.expect("list shared-a");
        let shared_entry = entry_id_of("shared-a");
        assert!(crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live);
        shared_b.listing = Some(store::Listing {
            entry_id: format!("{shared_entry:#x}"),
            tx: String::new(),
            listed_at: store::now(),
            live: true,
        });
        shared_b.stats.consecutive_failures = 1;
        store::save_route(&shared_b).unwrap();
        let (_, announce_entry, wake) = Box::pin(crate::withdraw_aborted_list(
            node,
            crate::AbortedList {
                route: &shared_b,
                entry: shared_entry,
                relist_tx: "",
                prev_listing: None,
                chain_may_be_live: true,
                failed_now: true,
                automatic: true,
            },
        ))
        .await;
        assert!(!announce_entry, "aborting shared-b must not announce delist of shared-a's entry");
        assert!(!wake);
        assert!(
            crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live,
            "shared-a's on-chain entry stays live when shared-b aborts"
        );
        assert!(!crate::chain::has_pending_delist(shared_entry));
        assert!(store::load_route("shared-b").unwrap().listing.is_none());
        // Even if `shared-b` carried a non-live marker pointing at `shared_entry`, `mend_listings` skips delisting it.
        store::update_route("shared-b", |r| {
            r.listing = Some(store::Listing { entry_id: format!("{shared_entry:#x}"), tx: String::new(), listed_at: store::now(), live: false });
        })
        .unwrap();
        *crate::MENDED.locked() = None;
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live,
            "mend_listings must not delist entry still served by live shared-a"
        );
        // 12b. Historical book entry protection: once `shared-a` publishes a newer body E2 (so its current marker
        // points at E2 while `share::held` still serves older book entry `shared_entry`), aborting `shared-b` on
        // `shared_entry` or running `mend_listings` still MUST NOT delist `shared_entry` on chain.
        store::update_route("shared-a", |r| {
            r.graph.steps[0].url = "https://shared-entry.example/api/v2/items?q={q}".into();
        })
        .unwrap();
        Box::pin(crate::list_route(node, "shared-a".into())).await.expect("list shared-a v2");
        let shared_v2_entry = entry_id_of("shared-a");
        assert_ne!(shared_v2_entry, shared_entry);
        assert!(crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live);
        assert!(crate::chain::entry_by_hash(&node.chain, shared_v2_entry).await.unwrap().unwrap().1.live);
        store::update_route("shared-b", |r| {
            r.listing = Some(store::Listing { entry_id: format!("{shared_entry:#x}"), tx: String::new(), listed_at: store::now(), live: true });
            r.stats.consecutive_failures = 1;
        })
        .unwrap();
        let shared_b_now = store::load_route("shared-b").unwrap();
        let (_, announce_hist, wake_hist) = Box::pin(crate::withdraw_aborted_list(
            node,
            crate::AbortedList {
                route: &shared_b_now,
                entry: shared_entry,
                relist_tx: "",
                prev_listing: None,
                chain_may_be_live: true,
                failed_now: true,
                automatic: true,
            },
        ))
        .await;
        assert!(!announce_hist && !wake_hist, "aborting shared-b must not delist shared-a's historical entry");
        assert!(
            crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live,
            "shared-a's historical book entry stays live when shared-b aborts"
        );
        store::update_route("shared-b", |r| {
            r.listing = Some(store::Listing { entry_id: format!("{shared_entry:#x}"), tx: String::new(), listed_at: store::now(), live: false });
        })
        .unwrap();
        *crate::MENDED.locked() = None;
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            crate::chain::entry_by_hash(&node.chain, shared_entry).await.unwrap().unwrap().1.live,
            "mend_listings must not delist historical book entry still served by live shared-a"
        );
        Box::pin(crate::delist_route(node, "shared-a".into())).await.unwrap();
        crate::delete_route("shared-a".into()).unwrap();
        crate::delete_route("shared-b".into()).unwrap();
    }

    async fn verify_paused_first_publish_backfill(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 13. Pausing global sharing mid-first-publish (`prev_listing == None`, `share == None`, `failed_now == false`):
        // `withdraw_aborted_list` withdraws the entry on chain AND restores `listing = None` so turning sharing back on
        // backfills it cleanly (with bumped version per R2.16) instead of permanently marking it `Waiting::OptedOut`.
        let pause_r = route("pause-first", "pause-first.example", 6, 2);
        store::save_route(&pause_r).unwrap();
        crate::list_route_auto(node, "pause-first".into()).await.expect("credit pause-first on chain");
        let pause_entry = entry_id_of("pause-first");
        assert!(crate::chain::entry_by_hash(&node.chain, pause_entry).await.unwrap().unwrap().1.live);
        let paused_s = Settings { share_routes: ShareMode::Off, ..s_all.clone() };
        store::save_settings(&paused_s).unwrap();
        let cur_pause = store::load_route("pause-first").unwrap();
        let (notify, announce, wake) = crate::withdraw_aborted_list(
            node,
            crate::AbortedList {
                route: &cur_pause,
                entry: pause_entry,
                relist_tx: "",
                prev_listing: None,
                chain_may_be_live: true,
                failed_now: false,
                automatic: true,
            },
        )
        .await;
        assert!(notify && announce && !wake);
        assert!(!crate::chain::entry_by_hash(&node.chain, pause_entry).await.unwrap().unwrap().1.live, "aborted first publish withdrawn on chain");
        assert!(store::load_route("pause-first").unwrap().listing.is_none(), "aborted first publish returns to listing=None");
        assert_eq!(standing_of("pause-first"), Waiting::Off, "while sharing is off, route waits Off (not OptedOut)");
        store::save_settings(&s_all).unwrap();
        assert_eq!(standing_of("pause-first"), Waiting::Queued, "re-enabling sharing makes aborted first publish eligible again");
        let ver_before = crate::listing::load_book(&node.chain).latest("pause-first").unwrap().listing.version;
        assert_eq!(tick(node).await, ["pause-first"], "tick backfills pause-first once sharing turns back on");
        let ver_after = crate::listing::load_book(&node.chain).latest("pause-first").unwrap().listing.version;
        assert!(ver_after > ver_before, "re-published route bumps listing version per R2.16");
        assert!(crate::chain::entry_by_hash(&node.chain, pause_entry).await.unwrap().unwrap().1.live);
        crate::delist_route(node, "pause-first".into()).await.unwrap();
        crate::delete_route("pause-first".into()).unwrap();
    }

    async fn verify_superseded_pending_delist_and_orphan_sweep(node: &std::sync::Arc<Node>) {
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 14. Superseded pending-delist entry: when `old_s_entry` has `has_pending_delist` and a passing call repairs
        // the route to `new_s_entry != old_s_entry`, `publish_held` refuses overwriting `old_s_entry`, while
        // `list_route_auto` withdraws `old_s_entry` BEFORE publishing `new_s_entry`; and `mend_listings` also sweeps
        // any orphaned `pending_delist_entries()` no longer referenced by any route's `listing.entry_id`.
        let mut sup = route("superseded", "superseded.example", 6, 2);
        sup.graph.steps[0].url = "https://superseded.example/api/v1/items?q={q}".into();
        store::save_route(&sup).unwrap();
        crate::list_route_auto(node, "superseded".into()).await.expect("list superseded v1");
        let old_s_entry = entry_id_of("superseded");
        assert!(crate::chain::entry_by_hash(&node.chain, old_s_entry).await.unwrap().unwrap().1.live);
        store::update_route("superseded", |r| {
            r.auto_delisted_failure = true;
            r.stats.consecutive_failures = 0;
            r.graph.steps[0].url = "https://superseded.example/api/v2/items?q={q}".into();
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        crate::chain::note_pending_delist(old_s_entry).unwrap();
        let sup_v2_body = recipe::of_route(&store::load_route("superseded").unwrap()).unwrap();
        let direct_err = crate::listing::publish_held(
            &node.chain,
            node.key().unwrap(),
            crate::listing::PublishArgs {
                name: &node.info.name,
                route_id: "superseded",
                description: "superseded v2",
                recipe: &sup_v2_body,
                fee: crate::STARTING_FEE,
                again: true,
                automatic: true,
            },
        )
        .await
        .expect_err("publish_held must refuse replacing an entry that still has pending_delist");
        assert!(direct_err.contains("pending delist"), "{direct_err}");
        crate::list_route_auto(node, "superseded".into()).await.expect("list_route_auto withdraws old pending-delist entry before publishing v2");
        let new_s_entry = entry_id_of("superseded");
        assert_ne!(new_s_entry, old_s_entry);
        assert!(!crate::chain::has_pending_delist(old_s_entry));
        assert!(!crate::chain::entry_by_hash(&node.chain, old_s_entry).await.unwrap().unwrap().1.live, "old broken entry withdrawn before v2 replaced it");
        assert!(crate::chain::entry_by_hash(&node.chain, new_s_entry).await.unwrap().unwrap().1.live, "repaired v2 entry is live on chain");
        // Orphaned pending-delist sweep in `mend_listings`: create a separate route, list+delist+delete it so NO live
        // route serves its entry (neither current marker nor historical book), then relist it directly (leaving
        // `needs_delist=true` with no live route referencing it), keep `MENDED` fresh, and prove `mend_listings` sweeps
        // and withdraws it immediately.
        let orphan_r = route("orphan-sweep", "orphan-sweep.example", 6, 2);
        store::save_route(&orphan_r).unwrap();
        Box::pin(crate::list_route_auto(node, "orphan-sweep".into())).await.expect("list orphan-sweep");
        let orphan_entry = entry_id_of("orphan-sweep");
        Box::pin(crate::delist_route(node, "orphan-sweep".into())).await.unwrap();
        crate::delete_route("orphan-sweep".into()).unwrap();
        Box::pin(crate::chain::relist_entry(&node.chain, node.key().unwrap(), orphan_entry, "orphan sweep")).await.unwrap();
        assert!(crate::chain::has_pending_delist(orphan_entry));
        assert!(crate::chain::entry_by_hash(&node.chain, orphan_entry).await.unwrap().unwrap().1.live);
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(!crate::chain::entry_by_hash(&node.chain, orphan_entry).await.unwrap().unwrap().1.live, "mend_listings sweeps orphaned pending_delist entry");
        assert!(!crate::chain::has_pending_delist(orphan_entry));
        // 15. Bulk `delist_all` (`unbrowse-node share delist`) must also opt out routes already auto-delisted on
        // failure (`live == false && auto_delisted_failure == true`), so a later passing call never brings them back.
        store::update_route("superseded", |r| {
            r.share = None;
            r.auto_delisted_failure = true;
            r.stats.consecutive_failures = 1;
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        let bulk = delist_all(node).await.expect("delist_all opts out already auto-delisted routes");
        assert!(bulk.iter().any(|id| id == "superseded"), "delist_all visited auto-delisted route: {bulk:?}");
        store::update_route("superseded", |r| r.stats.passed_at(store::now())).unwrap();
        let after_bulk = store::load_route("superseded").unwrap();
        assert_eq!(after_bulk.share, Some(false), "bulk delist sets permanent opt-out on auto-delisted route");
        assert!(!after_bulk.auto_delisted_failure, "bulk delist clears auto_delisted_failure");
        assert_eq!(view().routes.into_iter().find(|r| r.id == "superseded").unwrap().standing, Waiting::OptedOut);
        assert!(tick(node).await.is_empty(), "passing call after bulk delist never re-lists opted-out route");
        crate::delete_route("superseded".into()).unwrap();
    }

    async fn verify_aborted_show_same_body_recovery(node: &std::sync::Arc<Node>) {
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 16. Aborted same-body recovery after `Listings.show` credits a previously uncredited free listing:
        // When a free listing was auto-delisted before ever being credited on chain, a same-body recovery runs
        // `Listings.show` via `publish_held`'s active leaf while keeping `r.listing.live == false`. If a call fails
        // while `Listings.show` is confirming, `list_route_with` MUST still withdraw the newly credited entry on chain
        // so `delete_route` can never leave a live entry orphaned on chain.
        let orig_bps = s_all.coin_dev_buy_bps;
        store::save_settings(&Settings { coin_dev_buy_bps: 0, ..s_all.clone() }).unwrap();
        let free_r = route("free-recover", "free-recover.example", 6, 2);
        store::save_route(&free_r).unwrap();
        Box::pin(crate::list_route_auto(node, "free-recover".into())).await.expect("free-list uncredited route");
        let free_entry = entry_id_of("free-recover");
        assert!(
            crate::chain::entry_by_hash(&node.chain, free_entry).await.unwrap().is_none(),
            "free listing with coin_dev_buy_bps=0 is rooted but not credited on chain yet"
        );
        store::update_route("free-recover", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 500".into());
        })
        .unwrap();
        Box::pin(crate::delist_route_for(node, "free-recover".into(), false)).await.expect("auto-delist uncredited route");
        let delisted_free = store::load_route("free-recover").unwrap();
        assert!(!delisted_free.listing.as_ref().unwrap().live && delisted_free.auto_delisted_failure);
        // Route passes and upfront listing credit is now enabled (`coin_dev_buy_bps > 0`).
        store::update_route("free-recover", |r| r.stats.passed_at(store::now())).unwrap();
        store::save_settings(&Settings { coin_dev_buy_bps: orig_bps.max(500), ..s_all.clone() }).unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_free = node.clone();
        let recover_task = tokio::spawn(async move { crate::list_route_auto(&node_for_free, "free-recover".into()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !crate::chain::has_pending_show(free_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for Listings.show PendingShow");
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty())
                && !crate::chain::has_pending_show(free_entry)
            {
                let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Fail the route while `Listings.show` is confirming (`r.listing.live` is still `false`!).
        store::update_route("free-recover", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 504".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let show_abort_err = recover_task.await.unwrap().expect_err("mid-show failure must abort same-body recovery");
        assert!(show_abort_err.starts_with(crate::LIST_REFUSED_MID_PUBLISH_PREFIX), "{show_abort_err}");
        let after_show_abort = store::load_route("free-recover").unwrap();
        assert!(!after_show_abort.listing.as_ref().unwrap().live, "aborted recovery keeps live=false locally");
        assert!(after_show_abort.auto_delisted_failure, "aborted failing recovery keeps auto_delisted_failure");
        assert!(
            !crate::chain::entry_by_hash(&node.chain, free_entry).await.unwrap().unwrap().1.live,
            "newly credited entry is withdrawn on chain even though local marker stayed live=false"
        );
        assert!(!crate::chain::has_pending_delist(free_entry));
        crate::delete_route("free-recover".into()).expect("delete_route succeeds cleanly once chain entry is off");
    }

    async fn verify_late_auto_relist_sharing_off(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };

        // 17. Late automatic recovery relist when global sharing turns OFF before the timed-out tx mines:
        // `record_relist_error(..., automatic=true)` tentatively marks `live = true` while still eligible AND persists
        // `auto_relist = true`. If the owner then turns global sharing OFF before the tx mines, `mend_listings` MUST
        // flip `live = false` immediately (keeping `delete_route` blocked while pending) and withdraw the late relist
        // on chain once it mines — without touching an already-live route that has no pending relist.
        store::save_settings(&s_all).unwrap();
        store::save_route(&route("already-live", "already-live.example", 6, 2)).unwrap();
        store::save_route(&route("late-auto", "late-auto.example", 6, 2)).unwrap();
        Box::pin(crate::list_route_auto(node, "already-live".into())).await.expect("list already-live");
        Box::pin(crate::list_route_auto(node, "late-auto".into())).await.expect("list late-auto");
        let already_entry = entry_id_of("already-live");
        let late_entry = entry_id_of("late-auto");
        store::update_route("late-auto", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 500".into());
        })
        .unwrap();
        Box::pin(crate::delist_route_for(node, "late-auto".into(), false)).await.expect("auto-delist late-auto");
        store::update_route("late-auto", |r| r.stats.passed_at(store::now())).unwrap();
        let prev_late = store::load_route("late-auto").unwrap().listing;
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_for_late = node.clone();
        let late_tx_task = tokio::spawn(async move {
            crate::chain::relist_entry(&node_for_late.chain, node_for_late.key().unwrap(), late_entry, "late-auto").await
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !crate::chain::has_pending_show(late_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for late relistEntry PendingShow");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Timeout occurs while sharing is still ON: `record_relist_error(..., automatic=true)` marks live=true + auto_relist.
        let unsettled = crate::rpc::unsettled_error("relisting", "receipt timeout");
        crate::record_relist_error("late-auto", prev_late, &format!("{late_entry:#x}"), &unsettled, true);
        assert!(store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live);
        assert!(crate::chain::is_pending_auto_relist(late_entry));
        // Owner turns global sharing OFF before the timed-out relistEntry mines!
        crate::save_settings(Settings { share_routes: ShareMode::Off, ..s_all.clone() }).unwrap();
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            !store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live,
            "mend_listings immediately stops serving late automatic relist once global sharing turns off"
        );
        assert!(crate::delete_route("late-auto".into()).is_err(), "delete_route stays blocked while late relist is unmined");
        assert!(store::load_route("already-live").unwrap().listing.as_ref().unwrap().live, "already-live route stays live when sharing turns off");
        // Now the late relistEntry mines on chain.
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        late_tx_task.await.unwrap().expect("late relistEntry mines on chain");
        assert!(crate::chain::entry_by_hash(&node.chain, late_entry).await.unwrap().unwrap().1.live);
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, late_entry).await.unwrap().unwrap().1.live,
            "mend_listings withdraws late automatic relist on chain instead of accepting it under ShareMode::Off"
        );
        assert!(!crate::chain::has_pending_delist(late_entry));
        assert!(!crate::chain::is_pending_auto_relist(late_entry));
        let late_after = store::load_route("late-auto").unwrap();
        assert!(!late_after.listing.as_ref().unwrap().live && late_after.auto_delisted_failure);
        assert_eq!(standing_of("late-auto"), Waiting::Off);
        assert!(crate::chain::entry_by_hash(&node.chain, already_entry).await.unwrap().unwrap().1.live, "already-live route remains live on chain");
        // 17b. Same late automatic relist where the tx ALREADY mined before `mend_listings` runs (`l.live == true` and
        // `chain_live == true` simultaneously): `mend_listings` still withdraws it in one pass under `ShareMode::Off`,
        // whereas if sharing stays ON and the route stays passing, `mend_listings` accepts it and clears
        // `auto_delisted_failure = false` + `pending_delist`.
        store::save_settings(&s_all).unwrap();
        Box::pin(crate::chain::relist_entry(&node.chain, node.key().unwrap(), late_entry, "late-auto 17b")).await.unwrap();
        crate::record_relist_error("late-auto", store::load_route("late-auto").unwrap().listing, &format!("{late_entry:#x}"), &unsettled, true);
        assert!(store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live);
        assert!(crate::chain::is_pending_auto_relist(late_entry));
        crate::save_settings(Settings { share_routes: ShareMode::Off, ..s_all.clone() }).unwrap();
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, late_entry).await.unwrap().unwrap().1.live,
            "already-mined late automatic relist is withdrawn in one pass when global sharing is off"
        );
        assert!(!store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live);
        assert!(!crate::chain::has_pending_delist(late_entry));
        // Positive branch: sharing stays ON -> `mend_listings` accepts late relist and clears `auto_delisted_failure`.
        store::save_settings(&s_all).unwrap();
        Box::pin(crate::chain::relist_entry(&node.chain, node.key().unwrap(), late_entry, "late-auto 17c")).await.unwrap();
        crate::record_relist_error("late-auto", store::load_route("late-auto").unwrap().listing, &format!("{late_entry:#x}"), &unsettled, true);
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        let late_ok = store::load_route("late-auto").unwrap();
        assert!(late_ok.listing.as_ref().unwrap().live && !late_ok.auto_delisted_failure);
        assert!(!crate::chain::has_pending_delist(late_entry));
        assert!(crate::chain::entry_by_hash(&node.chain, late_entry).await.unwrap().unwrap().1.live);
        // 17d. Mid-await race in `mend_listings`: sharing is still ON when `mend_listings` starts (passing the
        // pre-await check), then turns OFF while `mend_listings` is awaiting `entry_by_hash`. The post-await re-check
        // under `settings_held()` MUST flip `live = false` and withdraw on chain instead of clearing `pending_delist`.
        store::update_route("late-auto", |r| {
            r.auto_delisted_failure = true;
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        crate::record_relist_error("late-auto", store::load_route("late-auto").unwrap().listing, &format!("{late_entry:#x}"), &unsettled, true);
        assert!(store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live);
        assert!(crate::chain::is_pending_auto_relist(late_entry));
        let anvil_port = crate::chain::url().port().unwrap();
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let flipped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flipped_srv = flipped.clone();
        let home_for_proxy = store::home();
        let s_off_proxy = Settings { share_routes: ShareMode::Off, ..s_all.clone() };
        let late_entry_calldata = hex::encode(late_entry.as_slice());
        let proxy_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let flipped = flipped_srv.clone();
            let home_for_proxy = home_for_proxy.clone();
            let s_off = s_off_proxy.clone();
            let entry_needle = late_entry_calldata.clone();
            async move {
                use axum::response::IntoResponse as _;
                let text = std::str::from_utf8(&body).unwrap_or("");
                // Flip global sharing OFF mid-await specifically on `entry_by_hash(late_entry)` (AFTER the pre-await
                // eligibility check in `mend_listings` has already seen `ShareMode::All`).
                if text.contains("eth_call")
                    && text.to_ascii_lowercase().contains(&entry_needle)
                    && !flipped.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = tokio::task::spawn_blocking(move || {
                        store::use_home(&home_for_proxy);
                        crate::save_settings(s_off)
                    })
                    .await;
                }
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(proxy_listener, proxy_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", proxy_port.to_string());
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        proxy_task.abort();
        assert!(flipped.load(std::sync::atomic::Ordering::SeqCst), "proxy intercepted entry_by_hash mid-await");
        assert!(
            !crate::chain::entry_by_hash(&node.chain, late_entry).await.unwrap().unwrap().1.live,
            "turning global sharing off mid-await in mend_listings withdraws late automatic relist on chain"
        );
        assert!(!store::load_route("late-auto").unwrap().listing.as_ref().unwrap().live);
        assert!(!crate::chain::has_pending_delist(late_entry));
        store::save_settings(&s_all).unwrap();
        Box::pin(crate::delist_route(node, "already-live".into())).await.unwrap();
        crate::delete_route("already-live".into()).unwrap();
        crate::delete_route("late-auto".into()).unwrap();
    }

    async fn verify_abort_crash_and_redeploy_pause_guards(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 18. Crash between persisting pending delist and clearing optimistic `live: true` on an aborted automatic
        // first publish when global sharing turns off: `withdraw_aborted_list` persists `note_pending_auto_relist`
        // (with `restore_unlisted = true`), so even if the process exits before flipping `l.live = false`, restart's
        // `mend_listings` still withdraws the entry on chain and restores `listing = None` instead of accepting it.
        store::save_route(&route("crash-abort", "crash-abort.example", 6, 2)).unwrap();
        Box::pin(crate::list_route_auto(node, "crash-abort".into())).await.expect("list crash-abort");
        let crash_entry = entry_id_of("crash-abort");
        assert!(crate::chain::entry_by_hash(&node.chain, crash_entry).await.unwrap().unwrap().1.live);
        crate::chain::note_pending_auto_relist(crash_entry, true).unwrap();
        crate::save_settings(Settings { share_routes: ShareMode::Off, ..s_all.clone() }).unwrap();
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, crash_entry).await.unwrap().unwrap().1.live,
            "restart mend_listings withdraws canceled automatic listing even if optimistic live=true survived crash"
        );
        assert!(store::load_route("crash-abort").unwrap().listing.is_none(), "aborted first publish returns to listing=None");
        assert!(!crate::chain::has_pending_delist(crash_entry));
        assert_eq!(standing_of("crash-abort"), Waiting::Off);
        store::save_settings(&s_all).unwrap();
        assert_eq!(standing_of("crash-abort"), Waiting::Queued);
        crate::delete_route("crash-abort".into()).unwrap();

        // 19. Pausing global sharing while backfilling a route carrying a stale `live: true` marker from an old
        // deployment (`autolist::listing_here` drops stale markers): `list_route_with` treats `prev_listing` as `None`
        // so the aborted publish rolls back to `listing = None` (eligible again once sharing turns back on) instead of
        // permanently opting the route out (`Waiting::OptedOut`).
        let mut redep_pause = route("redeploy-pause", "redeploy-pause.example", 6, 2);
        redep_pause.listing = Some(Listing {
            entry_id: format!("{:#x}", alloy::primitives::FixedBytes::<32>::repeat_byte(0x22)),
            tx: String::new(),
            listed_at: 1,
            live: true,
        });
        store::save_route(&redep_pause).unwrap();
        assert!(listing_here(&redep_pause, &crate::listing::load_book(&node.chain)).is_none());
        let expected_redep_body = recipe::of_route(&redep_pause).unwrap();
        let expected_redep_val = serde_json::to_value(&expected_redep_body).unwrap();
        let redep_entry = crate::chain::content_entry_id(&recipe::content_id(&recipe::canonical_json(&expected_redep_val)));
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_redep = node.clone();
        let redep_task = tokio::spawn(async move { crate::list_route_auto(&node_redep, "redeploy-pause".into()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !crate::chain::has_pending_show(redep_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for redeploy-pause Listings.show");
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty())
                && !crate::chain::has_pending_show(redep_entry)
            {
                let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        crate::save_settings(Settings { share_routes: ShareMode::Off, ..s_all.clone() }).unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let redep_err = redep_task.await.unwrap().expect_err("pausing sharing mid-redeploy-backfill must abort");
        assert!(redep_err.starts_with(crate::LIST_REFUSED_MID_PUBLISH_OPTED_OUT_PREFIX), "{redep_err}");
        assert!(
            !crate::chain::entry_by_hash(&node.chain, redep_entry).await.unwrap().unwrap().1.live,
            "aborted redeploy backfill entry withdrawn on chain"
        );
        assert!(store::load_route("redeploy-pause").unwrap().listing.is_none(), "aborted redeploy backfill rolls back to listing=None");
        assert_eq!(standing_of("redeploy-pause"), Waiting::Off);
        store::save_settings(&s_all).unwrap();
        assert_eq!(standing_of("redeploy-pause"), Waiting::Queued, "redeploy backfill stays eligible instead of OptedOut");
        assert_eq!(Box::pin(tick(node)).await, ["redeploy-pause"], "re-enabling sharing backfills redeploy-pause cleanly");
        assert!(crate::chain::entry_by_hash(&node.chain, redep_entry).await.unwrap().unwrap().1.live);
        Box::pin(crate::delist_route(node, "redeploy-pause".into())).await.unwrap();
        crate::delete_route("redeploy-pause".into()).unwrap();
    }

    async fn verify_mid_relist_graph_repair_guard(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 20. Concurrent call repairs a route's graph while automatic recovery awaits `relistEntry` confirmation:
        // `list_route_with` MUST reject marking the obsolete v1 entry live, immediately withdraw v1 on chain, keep
        // `auto_delisted_failure = true` with zero `RETRY_AFTER` backoff, and let `tick` immediately publish v2.
        let mut mid_rep = route("mid-repair", "mid-repair.example", 6, 2);
        mid_rep.graph.steps[0].url = "https://mid-repair.example/api/v1/items?q={q}".into();
        store::save_route(&mid_rep).unwrap();
        Box::pin(crate::list_route_auto(node, "mid-repair".into())).await.expect("list mid-repair v1");
        let v1_entry = entry_id_of("mid-repair");
        store::update_route("mid-repair", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 500".into());
        })
        .unwrap();
        Box::pin(crate::delist_route_for(node, "mid-repair".into(), false)).await.expect("auto-delist mid-repair v1");
        store::update_route("mid-repair", |r| r.stats.passed_at(store::now())).unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_rep = node.clone();
        let rep_task = tokio::spawn(async move { crate::list_route_auto(&node_rep, "mid-repair".into()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !crate::chain::has_pending_show(v1_entry) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for mid-repair relistEntry PendingShow");
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty())
                && !crate::chain::has_pending_show(v1_entry)
            {
                let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for mid-repair relistEntry tx");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Concurrent passing call repairs the route's graph to v2 while v1's relistEntry is awaiting confirmation.
        store::update_route("mid-repair", |r| {
            r.graph.steps[0].url = "https://mid-repair.example/api/v2/items?q={q}".into();
            r.stats.passed_at(store::now());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let rep_err = rep_task.await.unwrap().expect_err("mid-relist graph repair must abort obsolete v1 relist");
        assert!(rep_err.starts_with(crate::LIST_REFUSED_RECIPE_CHANGED_PREFIX), "{rep_err}");
        let after_rep_abort = store::load_route("mid-repair").unwrap();
        assert!(!after_rep_abort.listing.as_ref().unwrap().live && after_rep_abort.auto_delisted_failure);
        assert!(
            !crate::chain::entry_by_hash(&node.chain, v1_entry).await.unwrap().unwrap().1.live,
            "obsolete v1 entry withdrawn on chain when graph changed mid-relist"
        );
        assert_eq!(standing_of("mid-repair"), Waiting::Queued);
        assert_eq!(Box::pin(tick(node)).await, ["mid-repair"], "tick immediately publishes repaired v2 recipe");
        let v2_entry = entry_id_of("mid-repair");
        assert_ne!(v2_entry, v1_entry);
        assert!(crate::chain::entry_by_hash(&node.chain, v2_entry).await.unwrap().unwrap().1.live, "repaired v2 is live on chain");
        assert!(!crate::chain::entry_by_hash(&node.chain, v1_entry).await.unwrap().unwrap().1.live, "obsolete v1 stays delisted");
        Box::pin(crate::delist_route(node, "mid-repair".into())).await.unwrap();
        crate::delete_route("mid-repair".into()).unwrap();
    }

    async fn verify_round14_replacement_unsettled_and_timeout_guards(node: &std::sync::Arc<Node>) {
        let standing_of = |id: &str| view().routes.into_iter().find(|r| r.id == id).unwrap().standing;
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();

        // 21. Aborting a replacement (`E1 -> E2`) mid-publish when a call fails MUST withdraw BOTH `E2` AND the
        // previous live entry `E1` on chain (never stranding `E1`), and `delete_route` must refuse while any prior
        // book entry of the route carries `pending_delist`.
        let mut rep_r = route("replace-abort", "replace-abort.example", 6, 2);
        rep_r.graph.steps[0].url = "https://replace-abort.example/api/v1/items?q={q}".into();
        store::save_route(&rep_r).unwrap();
        Box::pin(crate::list_route(node, "replace-abort".into())).await.expect("list replace-abort v1");
        let e1 = entry_id_of("replace-abort");
        assert!(crate::chain::entry_by_hash(&node.chain, e1).await.unwrap().unwrap().1.live);
        store::update_route("replace-abort", |r| {
            r.graph.steps[0].url = "https://replace-abort.example/api/v2/items?q={q}".into();
        })
        .unwrap();
        let e2 = crate::compiled_entry_id(&store::load_route("replace-abort").unwrap()).unwrap();
        assert_ne!(e1, e2);
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([false])).await.unwrap();
        let node_rep = node.clone();
        let rep_task = tokio::spawn(async move { crate::list_route(&node_rep, "replace-abort".into()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !crate::chain::has_pending_show(e2) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for replace-abort e2 Listings.show");
            let pool = crate::rpc::devnet_cheat("txpool_content", serde_json::json!([])).await.unwrap();
            if pool.get("pending").and_then(|p| p.as_object()).is_some_and(|m| !m.is_empty())
                && !crate::chain::has_pending_show(e2)
            {
                let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        store::update_route("replace-abort", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 502".into());
        })
        .unwrap();
        crate::rpc::devnet_cheat("evm_setAutomine", serde_json::json!([true])).await.unwrap();
        let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
        let rep_err = rep_task.await.unwrap().expect_err("mid-publish failure on replacement must abort");
        assert!(rep_err.starts_with(crate::LIST_REFUSED_MID_PUBLISH_PREFIX), "{rep_err}");
        assert!(
            !crate::chain::entry_by_hash(&node.chain, e2).await.unwrap().unwrap().1.live,
            "aborted replacement e2 withdrawn on chain"
        );
        assert!(
            !crate::chain::entry_by_hash(&node.chain, e1).await.unwrap().unwrap().1.live,
            "previous live entry e1 also withdrawn on chain (not stranded)"
        );
        assert!(!store::load_route("replace-abort").unwrap().listing.as_ref().unwrap().live);
        crate::chain::note_pending_delist(e1).unwrap();
        assert!(
            crate::delete_route("replace-abort".into()).is_err(),
            "delete_route must refuse while prior book entry e1 still has pending_delist"
        );
        let _ = crate::chain::clear_pending_delist(e1);
        crate::delete_route("replace-abort".into()).unwrap();

        // 22. Unsettled/errored first automatic listing when global sharing pauses AFTER `publish_held` returns:
        // `publish_held` persisted `note_pending_auto_relist(first_entry, true)` (preserved across `note_pending_shows`),
        // so when `entry_by_hash` fails after sharing turns off, `list_route_auto` flips `live = false` immediately and
        // `mend_listings` withdraws `first_entry` on chain and restores `listing = None`.
        let first_r = route("unsettled-first", "unsettled-first.example", 6, 2);
        store::save_route(&first_r).unwrap();
        let first_entry = crate::compiled_entry_id(&first_r).unwrap();
        let anvil_port = crate::chain::url().port().unwrap();
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let entry_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let entry_calls_srv = entry_calls.clone();
        let home_for_proxy = store::home();
        let s_off_proxy = Settings { share_routes: ShareMode::Off, ..s_all.clone() };
        let first_entry_hex = hex::encode(first_entry.as_slice());
        let proxy_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let entry_calls = entry_calls_srv.clone();
            let home_for_proxy = home_for_proxy.clone();
            let s_off = s_off_proxy.clone();
            let entry_needle = first_entry_hex.clone();
            async move {
                use axum::response::IntoResponse as _;
                let text = std::str::from_utf8(&body).unwrap_or("");
                // Hit #0 is `show_listings` checking whether `first_entry` is credited before `Listings.show`;
                // Hit #1 is `list_route_with::settle_and_read::entry_by_hash` AFTER `publish_held` and the first
                // eligibility check have completed and `Listings.show` has credited `first_entry` on chain.
                if text.contains("eth_call")
                    && text.to_ascii_lowercase().contains(&entry_needle)
                {
                    let hit = entry_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if hit == 1 {
                        let _ = tokio::task::spawn_blocking(move || {
                            store::use_home(&home_for_proxy);
                            crate::save_settings(s_off)
                        })
                        .await;
                    }
                    if hit >= 1 {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            [("content-type", "application/json")],
                            axum::body::Bytes::from_static(b"{\"error\":\"rpc unavailable\"}"),
                        )
                            .into_response();
                    }
                }
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(proxy_listener, proxy_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", proxy_port.to_string());
        let first_err = Box::pin(crate::list_route_auto(node, "unsettled-first".into())).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        proxy_task.abort();
        assert!(entry_calls.load(std::sync::atomic::Ordering::SeqCst) >= 2, "proxy intercepted post-publish entry_by_hash");
        assert!(first_err.is_err(), "errored post-publish read returns Err");
        assert!(
            !store::load_route("unsettled-first").unwrap().listing.as_ref().unwrap().live,
            "local marker flips live=false immediately when sharing paused before settle/read completed"
        );
        assert!(crate::chain::is_pending_auto_relist(first_entry), "auto_relist guard survived Listings.show");
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(
            !crate::chain::entry_by_hash(&node.chain, first_entry).await.unwrap().unwrap().1.live,
            "mend_listings withdraws unsettled first listing after sharing pause"
        );
        assert!(store::load_route("unsettled-first").unwrap().listing.is_none(), "withdrawn first publish returns to listing=None");
        assert!(!crate::chain::has_pending_delist(first_entry));
        assert_eq!(standing_of("unsettled-first"), Waiting::Off);
        store::save_settings(&s_all).unwrap();
        assert_eq!(standing_of("unsettled-first"), Waiting::Queued);
        crate::delete_route("unsettled-first".into()).unwrap();

        // 23. Timed-out `delistEntry` (broadcast mines on chain after `on_signed` set `auto_delisted_failure = true`,
        // but RPC drops HTTP response so `delist_route_for` returns Err before `apply_delist_mark`, leaving `l.live = true`
        // locally): once a passing call clears `consecutive_failures`, `mend_listings` MUST bypass `MEND_EVERY` and
        // reconcile immediately so `tick` relists in the same pass without waiting 10 minutes.
        store::save_route(&route("timedout-delist", "timedout-delist.example", 6, 2)).unwrap();
        Box::pin(crate::list_route_auto(node, "timedout-delist".into())).await.expect("list timedout-delist");
        let td_entry = entry_id_of("timedout-delist");
        assert!(crate::chain::entry_by_hash(&node.chain, td_entry).await.unwrap().unwrap().1.live);
        store::update_route("timedout-delist", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 503".into());
        })
        .unwrap();
        let td_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let td_port = td_listener.local_addr().unwrap().port();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dropped_srv = dropped.clone();
        let td_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let dropped = dropped_srv.clone();
            async move {
                use axum::response::IntoResponse as _;
                let is_send = std::str::from_utf8(&body).is_ok_and(|t| t.contains("eth_sendRawTransaction"));
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                if is_send && !dropped.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        [("content-type", "application/json")],
                        axum::body::Bytes::from_static(b"{\"error\":\"gateway timeout after broadcast\"}"),
                    )
                        .into_response();
                }
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let td_task = tokio::spawn(async move {
            let _ = axum::serve(td_listener, td_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", td_port.to_string());
        let td_err = Box::pin(crate::delist_route_for(node, "timedout-delist".into(), false)).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        td_task.abort();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst), "proxy intercepted delistEntry broadcast");
        assert!(td_err.is_err(), "dropped RPC response makes delist_route_for return Err before apply_delist_mark");
        let after_drop = store::load_route("timedout-delist").unwrap();
        assert!(after_drop.listing.as_ref().unwrap().live && after_drop.auto_delisted_failure);
        let mine_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::chain::entry_by_hash(&node.chain, td_entry).await.unwrap().unwrap().1.live {
            assert!(tokio::time::Instant::now() < mine_deadline, "timed-out delistEntry actually mined off-chain");
            let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Passing call clears failure streak; even with `MENDED` freshly set (<10m), `mend_listings` + `tick` restore it immediately.
        store::update_route("timedout-delist", |r| r.stats.passed_at(store::now())).unwrap();
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        let after_mend = store::load_route("timedout-delist").unwrap();
        assert!(!after_mend.listing.as_ref().unwrap().live && after_mend.auto_delisted_failure);
        assert_eq!(Box::pin(tick(node)).await, ["timedout-delist"], "recovered route relists immediately in the same pass");
        let after_relist = store::load_route("timedout-delist").unwrap();
        assert!(after_relist.listing.as_ref().unwrap().live && !after_relist.auto_delisted_failure);
        assert!(crate::chain::entry_by_hash(&node.chain, td_entry).await.unwrap().unwrap().1.live);
        Box::pin(crate::delist_route(node, "timedout-delist".into())).await.unwrap();
        crate::delete_route("timedout-delist".into()).unwrap();
    }

    async fn verify_round15_shared_replace_and_presend_recovery(node: &std::sync::Arc<Node>) {
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();
        let anvil_port = crate::chain::url().port().unwrap();

        // 24. Replacing unique live entry `e1` with `e2` (already served by another live route `rep-shared-holder`)
        // when the route fails during post-publish `settle_and_read` and that read returns an RPC error: the shared
        // branch MUST still record `pending_delist(e1)` so `delete_route` refuses until `mend_listings` withdraws `e1`,
        // while keeping `rep-shared-holder`'s shared `e2` live on chain.
        let mut holder = route("rep-shared-holder", "rep-shared.example", 6, 2);
        holder.graph.steps[0].url = "https://rep-shared.example/api/v2/items?q={q}".into();
        store::save_route(&holder).unwrap();
        Box::pin(crate::list_route(node, "rep-shared-holder".into())).await.expect("list holder e2");
        let e2 = entry_id_of("rep-shared-holder");
        let mut rep_a = route("rep-shared-a", "rep-shared.example", 6, 2);
        rep_a.graph.steps[0].url = "https://rep-shared.example/api/v1/items?q={q}".into();
        store::save_route(&rep_a).unwrap();
        Box::pin(crate::list_route(node, "rep-shared-a".into())).await.expect("list rep-shared-a e1");
        let e1 = entry_id_of("rep-shared-a");
        assert_ne!(e1, e2);
        store::update_route("rep-shared-a", |r| {
            r.graph.steps[0].url = "https://rep-shared.example/api/v2/items?q={q}".into();
        })
        .unwrap();
        assert_eq!(crate::compiled_entry_id(&store::load_route("rep-shared-a").unwrap()), Some(e2));
        let sh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sh_port = sh_listener.local_addr().unwrap().port();
        let e2_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let e2_hits_srv = e2_hits.clone();
        let home_sh = store::home();
        let e2_hex = hex::encode(e2.as_slice());
        let sh_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let hits = e2_hits_srv.clone();
            let home_sh = home_sh.clone();
            let needle = e2_hex.clone();
            async move {
                use axum::response::IntoResponse as _;
                let text = std::str::from_utf8(&body).unwrap_or("");
                // Hit #0 is `show_listings` checking whether `e2` is already credited; hit #1 is `list_route_with`'s
                // post-publish `entry_by_hash(e2)` inside `settle_and_read`.
                if text.contains("eth_call") && text.to_ascii_lowercase().contains(&needle) {
                    let hit = hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if hit == 1 {
                        let _ = tokio::task::spawn_blocking(move || {
                            store::use_home(&home_sh);
                            store::update_route("rep-shared-a", |r| {
                                r.stats.consecutive_failures = 1;
                                r.stats.last_error = Some("HTTP 500".into());
                            })
                        })
                        .await;
                    }
                    if hit >= 1 {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            [("content-type", "application/json")],
                            axum::body::Bytes::from_static(b"{\"error\":\"rpc unavailable\"}"),
                        )
                            .into_response();
                    }
                }
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let sh_task = tokio::spawn(async move {
            let _ = axum::serve(sh_listener, sh_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", sh_port.to_string());
        let sh_err = Box::pin(crate::list_route(node, "rep-shared-a".into())).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        sh_task.abort();
        assert!(e2_hits.load(std::sync::atomic::Ordering::SeqCst) >= 2, "proxy intercepted post-publish entry_by_hash(e2)");
        assert!(sh_err.is_err());
        let rep_a_after = store::load_route("rep-shared-a").unwrap();
        assert!(!rep_a_after.listing.as_ref().unwrap().live && rep_a_after.auto_delisted_failure);
        assert!(crate::chain::has_pending_delist(e1), "shared replacement abort MUST persist pending_delist for old e1");
        assert!(crate::delete_route("rep-shared-a".into()).is_err(), "delete_route must refuse while e1 is still pending delist");
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(!crate::chain::entry_by_hash(&node.chain, e1).await.unwrap().unwrap().1.live, "mend_listings withdrew old unique e1");
        assert!(crate::chain::entry_by_hash(&node.chain, e2).await.unwrap().unwrap().1.live, "holder's shared e2 stays live");
        assert!(!crate::chain::has_pending_delist(e1));
        crate::delete_route("rep-shared-a".into()).unwrap();
        Box::pin(crate::delist_route(node, "rep-shared-holder".into())).await.unwrap();
        crate::delete_route("rep-shared-holder".into()).unwrap();

        // 25. Passing call clears `consecutive_failures` while `delist_route_for(..., false)` is preparing the tx
        // (during `eth_estimateGas`, right before `on_signed` / `send_raw_transaction`): `on_signed` MUST abort before
        // broadcast so ZERO `delistEntry` tx is sent, zero gas is spent, and the healthy listing stays live.
        store::save_route(&route("recover-presend", "recover-presend.example", 6, 2)).unwrap();
        Box::pin(crate::list_route_auto(node, "recover-presend".into())).await.expect("list recover-presend");
        let pre_entry = entry_id_of("recover-presend");
        store::update_route("recover-presend", |r| {
            r.stats.consecutive_failures = 1;
            r.stats.last_error = Some("HTTP 502".into());
        })
        .unwrap();
        let pre_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pre_port = pre_listener.local_addr().unwrap().port();
        let recovered_injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let raw_txs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rec_srv = recovered_injected.clone();
        let raw_srv = raw_txs.clone();
        let home_pre = store::home();
        let pre_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let rec_srv = rec_srv.clone();
            let raw_srv = raw_srv.clone();
            let home_pre = home_pre.clone();
            async move {
                use axum::response::IntoResponse as _;
                let text = std::str::from_utf8(&body).unwrap_or("");
                if text.contains("eth_sendRawTransaction") {
                    raw_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                if text.contains("eth_estimateGas") && !rec_srv.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let _ = tokio::task::spawn_blocking(move || {
                        store::use_home(&home_pre);
                        store::update_route("recover-presend", |r| r.stats.passed_at(store::now()))
                    })
                    .await;
                }
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let pre_task = tokio::spawn(async move {
            let _ = axum::serve(pre_listener, pre_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", pre_port.to_string());
        let pre_res = Box::pin(crate::delist_route_for(node, "recover-presend".into(), false)).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        pre_task.abort();
        assert!(recovered_injected.load(std::sync::atomic::Ordering::SeqCst), "proxy intercepted eth_estimateGas");
        assert!(pre_res.is_ok(), "aborted pre-send withdrawal returns Ok: {pre_res:?}");
        assert_eq!(raw_txs.load(std::sync::atomic::Ordering::SeqCst), 0, "no delistEntry broadcast after pre-send recovery");
        let after_pre = store::load_route("recover-presend").unwrap();
        assert!(after_pre.listing.as_ref().unwrap().live && !after_pre.auto_delisted_failure);
        assert!(crate::chain::entry_by_hash(&node.chain, pre_entry).await.unwrap().unwrap().1.live);
        Box::pin(crate::delist_route(node, "recover-presend".into())).await.unwrap();
        crate::delete_route("recover-presend".into()).unwrap();
    }

    async fn verify_round16_manual_relist_and_superseded_sweep_guards(node: &std::sync::Arc<Node>) {
        let entry_id_of = |id: &str| {
            store::load_route(id)
                .unwrap()
                .listing
                .unwrap()
                .entry_id
                .parse::<alloy::primitives::FixedBytes<32>>()
                .unwrap()
        };
        let s_all = Settings { share_routes: ShareMode::All, list_per_day: None, share_previewed: true, ..store::load_settings() };
        store::save_settings(&s_all).unwrap();
        let anvil_port = crate::chain::url().port().unwrap();

        // 26. Explicit manual `list_route` after manual delist (`share = Some(false)`), even with a stale
        // `auto_relist = true` guard left behind by an earlier automatic attempt: when `relistEntry`'s RPC response
        // drops/times out after broadcast and mines late, `mend_listings` MUST keep the manual listing live (matching
        // a timely receipt), while an automatic relist guard with `share = Some(false)` IS still withdrawn.
        store::save_route(&route("manual-late", "manual-late.example", 6, 2)).unwrap();
        Box::pin(crate::list_route(node, "manual-late".into())).await.expect("initial manual list");
        let ml_entry = entry_id_of("manual-late");
        Box::pin(crate::delist_route(node, "manual-late".into())).await.expect("manual delist");
        assert_eq!(store::load_route("manual-late").unwrap().share, Some(false));
        assert!(!crate::chain::entry_by_hash(&node.chain, ml_entry).await.unwrap().unwrap().1.live);
        crate::chain::note_pending_auto_relist(ml_entry, false).unwrap();

        let ml_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ml_port = ml_listener.local_addr().unwrap().port();
        let dropped_relist = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let drop_srv = dropped_relist.clone();
        let ml_needle = hex::encode(ml_entry.as_slice());
        let ml_app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let drop_srv = drop_srv.clone();
            let ml_needle = ml_needle.clone();
            async move {
                use axum::response::IntoResponse as _;
                let is_relist_send = std::str::from_utf8(&body).is_ok_and(|t| {
                    t.contains("eth_sendRawTransaction") && t.to_ascii_lowercase().contains(&ml_needle)
                });
                let resp = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{anvil_port}/"))
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = axum::http::StatusCode::from_u16(resp.status().as_u16()).unwrap();
                let bytes = resp.bytes().await.unwrap();
                if is_relist_send && !drop_srv.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        [("content-type", "application/json")],
                        axum::body::Bytes::from_static(b"{\"error\":\"gateway timeout after broadcast\"}"),
                    )
                        .into_response();
                }
                (status, [("content-type", "application/json")], bytes).into_response()
            }
        });
        let ml_task = tokio::spawn(async move {
            let _ = axum::serve(ml_listener, ml_app).await;
        });
        std::env::set_var("UNBROWSE_DEVNET_PORT", ml_port.to_string());
        let ml_err = Box::pin(crate::list_route(node, "manual-late".into())).await;
        std::env::set_var("UNBROWSE_DEVNET_PORT", anvil_port.to_string());
        ml_task.abort();
        assert!(dropped_relist.load(std::sync::atomic::Ordering::SeqCst), "proxy intercepted manual relistEntry");
        assert!(ml_err.is_err(), "dropped RPC response surfaces error from list_route");
        assert!(!crate::chain::is_pending_auto_relist(ml_entry), "manual relist clears stale auto_relist");
        assert!(store::load_route("manual-late").unwrap().listing.as_ref().unwrap().live, "manual unsettled relist stays tentatively live");
        let mine_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !crate::chain::entry_by_hash(&node.chain, ml_entry).await.unwrap().unwrap().1.live {
            assert!(tokio::time::Instant::now() < mine_deadline, "manual relistEntry mined on chain");
            let _ = crate::rpc::devnet_cheat("evm_mine", serde_json::json!([])).await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(store::load_route("manual-late").unwrap().listing.as_ref().unwrap().live, "mend_listings MUST accept late manual relist despite share = Some(false)");
        assert!(crate::chain::entry_by_hash(&node.chain, ml_entry).await.unwrap().unwrap().1.live, "manual relist stays live on chain");
        assert!(!crate::chain::has_pending_delist(ml_entry));

        // Contrast: an automatic relist guard (`is_pending_auto_relist == true`) with `share = Some(false)` IS withdrawn.
        crate::chain::note_pending_auto_relist(ml_entry, false).unwrap();
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(!store::load_route("manual-late").unwrap().listing.as_ref().unwrap().live, "automatic relist guard with share = Some(false) is withdrawn");
        assert!(!crate::chain::entry_by_hash(&node.chain, ml_entry).await.unwrap().unwrap().1.live);
        assert!(!crate::chain::has_pending_delist(ml_entry));
        crate::delete_route("manual-late".into()).unwrap();

        // 27a. Pending-delist sweep & `share::held` when a route is already live on a newer entry `e2` while its own
        // older historical entry `e1` still carries `has_pending_delist(e1) == true`: `share::held` MUST refuse `e1`,
        // and `mend_listings` MUST withdraw `e1` on chain (never clearing `pending_delist(e1)` via `entry_live_elsewhere`),
        // leaving `e2` live.
        let mut r_sweep = route("sup-sweep", "sup-sweep.example", 6, 2);
        r_sweep.graph.steps[0].url = "https://sup-sweep.example/api/v1/items?q={q}".into();
        store::save_route(&r_sweep).unwrap();
        Box::pin(crate::list_route(node, "sup-sweep".into())).await.expect("list sup-sweep e1");
        let s_e1 = entry_id_of("sup-sweep");
        let s_e1_cid = crate::listing::load_book(&node.chain)
            .listings
            .into_iter()
            .find(|k| k.listing.entry() == s_e1)
            .unwrap()
            .listing
            .content_id;
        store::update_route("sup-sweep", |r| {
            r.graph.steps[0].url = "https://sup-sweep.example/api/v2/items?q={q}".into();
        })
        .unwrap();
        Box::pin(crate::list_route(node, "sup-sweep".into())).await.expect("list sup-sweep e2");
        let s_e2 = entry_id_of("sup-sweep");
        assert_ne!(s_e1, s_e2);
        assert!(crate::chain::entry_by_hash(&node.chain, s_e1).await.unwrap().unwrap().1.live);
        crate::chain::note_pending_delist(s_e1).unwrap();
        assert!(
            crate::share::held_entries_for_test(&node.chain, &s_e1_cid).is_empty(),
            "share::held must not serve historical entry queued for withdrawal"
        );
        assert!(!crate::entry_live_elsewhere(&node.chain, "", s_e1), "pending-delist historical entry must not look live elsewhere");
        *crate::MENDED.locked() = Some(std::time::Instant::now());
        Box::pin(crate::mend_listings(node)).await;
        assert!(!crate::chain::entry_by_hash(&node.chain, s_e1).await.unwrap().unwrap().1.live, "mend_listings withdrew obsolete historical e1");
        assert!(crate::chain::entry_by_hash(&node.chain, s_e2).await.unwrap().unwrap().1.live, "current live e2 stays live");
        assert!(!crate::chain::has_pending_delist(s_e1));

        // 27b. Recovery `list_route_auto` from `e2 (live: false)` onto `e3` when an earlier historical entry `e2_old`
        // (distinct from `prev_listing`) still carries `pending_delist`: `list_route_with` MUST withdraw all historical
        // pending entries before publishing `e3`.
        store::update_route("sup-sweep", |r| {
            r.graph.steps[0].url = "https://sup-sweep.example/api/v3/items?q={q}".into();
        })
        .unwrap();
        Box::pin(crate::list_route(node, "sup-sweep".into())).await.expect("list sup-sweep e3");
        let s_e3 = entry_id_of("sup-sweep");
        assert_ne!(s_e2, s_e3);
        // Simulate aborted replacement leaving `s_e2` live + pending delist while `prev_listing` moved to `s_e3 (live: false)`.
        crate::chain::note_pending_delist(s_e2).unwrap();
        store::update_route("sup-sweep", |r| {
            r.auto_delisted_failure = true;
            r.graph.steps[0].url = "https://sup-sweep.example/api/v4/items?q={q}".into();
            if let Some(l) = r.listing.as_mut() {
                l.live = false;
            }
        })
        .unwrap();
        Box::pin(crate::list_route_auto(node, "sup-sweep".into())).await.expect("recover onto e4");
        let s_e4 = entry_id_of("sup-sweep");
        assert_ne!(s_e3, s_e4);
        assert!(!crate::chain::entry_by_hash(&node.chain, s_e2).await.unwrap().unwrap().1.live, "list_route_with withdrew earlier historical pending e2 before publishing e4");
        assert!(!crate::chain::has_pending_delist(s_e2));
        assert!(crate::chain::entry_by_hash(&node.chain, s_e4).await.unwrap().unwrap().1.live);
        Box::pin(crate::delist_route(node, "sup-sweep".into())).await.unwrap();
        crate::delete_route("sup-sweep".into()).unwrap();
    }
}
