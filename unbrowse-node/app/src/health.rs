//! Whether the node is alive, and whether it is ready, said apart as a probe would read them (`GET /v1/health`). A
//! node that answers is alive. A local node (the owner keeps it off the network) is ready once its root key and
//! identity are: it needs no chain (R1.35). A node on the network is ready once each part it needs to take part is up:
//! its chain, the Settlement contract on it, its root key, the wallet that key is, and the peer network.
//!
//! The node joins the peer network on its own wallet, with no sign-in (spec §86), once its chain, Settlement and key
//! are ready (`to_join`): a node that couldn't be paid, or couldn't sign what it serves, never offers to serve. Its
//! first write, the identity registration, is paid from that wallet, so a node whose wallet holds no USDC yet says so
//! here and joins once it does.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{chain, update, Node};
use crate::sync::Locked;

pub const HEADER_VERSION: &str = "x-unbrowse-version";
pub const HEADER_GIT_SHA: &str = "x-unbrowse-git-sha";
pub const HEADER_BINARY_SHA: &str = "x-unbrowse-binary-sha";

/// Immutable identity of this running daemon binary so stale orphan binaries on live ports are immediately detectable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BinaryStamp {
    pub version: String,
    pub git_sha: String,
    pub binary_sha: String,
}

static BINARY_STAMP: OnceLock<BinaryStamp> = OnceLock::new();

/// Computes and caches the running binary's version, git SHA, and SHA-256 digest of `current_exe()`.
pub fn binary_stamp() -> &'static BinaryStamp {
    BINARY_STAMP.get_or_init(|| {
        let binary_sha = std::env::current_exe()
            .ok()
            .and_then(|p| std::fs::read(p).ok())
            .map(|bytes| format!("sha256:{}", hex::encode(Sha256::digest(&bytes))))
            .unwrap_or_else(|| "unknown".to_string());
        BinaryStamp {
            version: env!("CARGO_PKG_VERSION").to_string(),
            git_sha: option_env!("UNBROWSE_GIT_SHA").unwrap_or("unknown").to_string(),
            binary_sha,
        }
    })
}

fn is_valid_binary_sha(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Verifies a running daemon's reported stamp against `expected`, failing closed if an orphan or stale binary holds
/// the live port, or if either digest is unavailable (`"unknown"` / malformed).
pub fn verify_running_binary_stamp(
    expected: &BinaryStamp,
    reported_sha: Option<&str>,
    reported_version: Option<&str>,
) -> Result<(), String> {
    if !is_valid_binary_sha(&expected.binary_sha) {
        return Err(format!(
            "stale orphan binary check failed closed: local binary_sha={} is unavailable or invalid",
            expected.binary_sha
        ));
    }
    let sha = reported_sha
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "stale orphan binary on live port: missing {HEADER_BINARY_SHA} (expected {} v{})",
                expected.binary_sha, expected.version
            )
        })?;
    if !is_valid_binary_sha(sha) {
        return Err(format!(
            "stale orphan binary on live port: unverifiable binary_sha={sha} (expected {})",
            expected.binary_sha
        ));
    }
    if sha != expected.binary_sha {
        return Err(format!(
            "stale orphan binary on live port: running binary_sha={sha} does not match expected {}",
            expected.binary_sha
        ));
    }
    if let Some(ver) = reported_version.map(str::trim).filter(|s| !s.is_empty()) {
        if ver != expected.version {
            return Err(format!(
                "stale orphan binary on live port: running version={ver} does not match expected {}",
                expected.version
            ));
        }
    }
    Ok(())
}

/// Probes `GET http://127.0.0.1:{port}/v1/health` when a bind conflict occurs so startup logs immediately name any
/// stale orphan binary holding the live port.
pub async fn probe_port_binary_stamp(port: u16) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(1))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/v1/health"))
        .send()
        .await
        .map_err(|e| format!("unable to probe existing listener on port {port}: {e}"))?;
    let hdr_sha = resp.headers().get(HEADER_BINARY_SHA).and_then(|v| v.to_str().ok()).map(str::to_string);
    let hdr_ver = resp.headers().get(HEADER_VERSION).and_then(|v| v.to_str().ok()).map(str::to_string);
    let body: Option<serde_json::Value> = resp.json().await.ok();
    let body_sha = body.as_ref().and_then(|b| b.get("binary_sha")).and_then(|v| v.as_str()).map(str::to_string);
    let body_ver = body.as_ref().and_then(|b| b.get("version")).and_then(|v| v.as_str()).map(str::to_string);
    verify_running_binary_stamp(
        binary_stamp(),
        hdr_sha.as_deref().or(body_sha.as_deref()),
        hdr_ver.as_deref().or(body_ver.as_deref()),
    )
}

/// One part of readiness: whether it is up, and what it is or why not, in a line.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Check {
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Health {
    /// Always true in an answer: a node that isn't alive doesn't answer.
    pub alive: bool,
    /// Every check is ok.
    pub ready: bool,
    pub version: String,
    pub git_sha: String,
    pub binary_sha: String,
    pub checks: BTreeMap<&'static str, Check>,
}

fn check(r: Result<String, String>) -> Check {
    match r {
        Ok(detail) => Check { ok: true, detail },
        Err(detail) => Check { ok: false, detail },
    }
}

/// The chain answers: the live network's RPC as the chain it is named for, or the devnet started. Its name only: the
/// owner's RPC address can carry their provider's key, and this answer goes to anyone on this machine.
fn chain_mismatch_error() -> Option<String> {
    if let Some(msg) = chain::headless_chain_mismatch() {
        return Some(msg);
    }
    if crate::remote::public_home() || crate::store::load_settings().headless_only {
        return chain::unchosen_live_mismatch(
            crate::build_config::default_chain(),
            std::env::var("UNBROWSE_CHAIN").ok().as_deref(),
        );
    }
    None
}

fn chain_up(n: &Node) -> Result<String, String> {
    if let Some(mismatch) = chain_mismatch_error() {
        return Err(mismatch);
    }
    if let Some(e) = n.chain_error.locked().clone() {
        return Err(e);
    }
    match (n.chain.network(), n.chain.deployed()) {
        // The second RPC's state too, loudly when one is missing: never its address, which can carry a provider's key.
        (Some(net), _) => {
            let line = match crate::rpc::second_rpc_state() {
                (state, Some(held)) => format!("{} (second RPC {state}: {held})", net.name),
                (state, None) => format!("{} (second RPC {state})", net.name),
            };
            // While the two RPCs' logs disagree, the owner sees it here for as long as it lasts (R11-CHAIN-3).
            Ok(match crate::chain::ranking_disagrees() {
                Some(why) => format!("{line}; route reputation isn't read on while the RPCs disagree: {why}"),
                None => line,
            })
        }
        (None, Ok(_)) => Ok("the devnet".to_string()),
        (None, Err(_)) => Err("the chain is still starting".into()),
    }
}

fn settlement(n: &Node) -> Result<String, String> {
    n.chain.deployed().map(|d| format!("Settlement {:#x}", d.settlement))
}

fn keys(n: &Node) -> Result<String, String> {
    n.key().map(|_| "the root key is readable".to_string())
}

/// The wallet the root key is, on Arc: the node's own, which it joins, pays and earns with. Said ready, never named:
/// this answer needs no token, and an address would tie this machine's account to the owner's wallet and its history
/// for anyone on it. The owner reads it with their token (`identity`).
fn identity(n: &Node) -> Result<String, String> {
    chain::owner_address(n.key()?).map(|_| "ready: this node's own wallet on Arc".to_string())
}

fn network(n: &Node) -> Result<String, String> {
    match crate::terms::standing(&crate::store::load_settings()) {
        // Turned off with the node running: it is still there until the restart that takes it off goes through.
        crate::terms::Standing::KeptOff if n.peers().is_some() => return Ok("leaving: the owner took this node off the peer network, and it leaves once no call is under way".into()),
        crate::terms::Standing::KeptOff => return Ok("off: the owner keeps this node off the peer network".into()),
        // As local as a node kept off, and as ready: it waits on its owner, and nothing here is broken.
        crate::terms::Standing::TermsDue => return Ok(format!("waiting: {}", crate::terms::due())),
        crate::terms::Standing::Joins => {}
    }
    if !on_network(n) {
        return Ok(LOCAL.into());
    }
    if update::below_minimum() {
        return Err(format!("this node is older than the network takes ({}): it joins once it has updated", update::min_version().unwrap_or_default()));
    }
    if n.peers().is_some() {
        return Ok("joined".into());
    }
    if n.net.get().is_some() {
        return Err("left the peer network to restart, and didn't start again: restart the node to rejoin".into());
    }
    to_join(n)?;
    Err(match JOIN_ERROR.locked().clone() {
        Some(e) => format!("joining: {e}"),
        None => "joining".into(),
    })
}

#[cfg(test)]
pub(crate) fn network_said(n: &Node) -> Result<String, String> {
    network(n)
}

/// What a node the owner keeps off the network is: local, and ready as that (R1.35).
pub const LOCAL: &str = "local: the owner keeps this node off the network, so routes stay on this node (Join the peer network, in the Unbrowse app's Settings, joins on its own wallet; no sign-in needed)";

/// Why the node's last try to join the peer network failed, said by `network` while it tries again: most often that its
/// wallet holds no USDC yet for its identity's registration.
pub static JOIN_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Latest join error with wallet addresses and URLs scrubbed, safe to return on `/remote/role`.
pub(crate) fn join_error_unnamed() -> Option<String> {
    JOIN_ERROR.locked().as_deref().map(unnamed)
}

/// Latest observed on-chain settlement readiness for a public peer, refreshed asynchronously by `claim_loop`.
#[derive(Clone, Debug, PartialEq)]
pub struct PublicSettlementStatus {
    /// On-chain `agentOf(owner, public_agent)` active cap in USDC (`0.0` if missing, revoked, or expired).
    pub agent_cap_usdc: f64,
    /// Spendable USDC deposited in `LeanSettlement` for the node's own wallet.
    pub spendable_deposit_usdc: f64,
    /// Native gas balance in whole coins (USDC on Arc).
    pub wallet_gas_usdc: f64,
    /// Minimum native gas reserve floor required for writes (`store::GAS_RESERVE_USDC`).
    pub min_gas_usdc: f64,
    /// Last RPC/probe error if on-chain readiness could not be read.
    pub probe_error: Option<String>,
}

static PUBLIC_SETTLEMENT: std::sync::Mutex<Option<(std::path::PathBuf, PublicSettlementStatus)>> =
    std::sync::Mutex::new(None);

/// Records or clears the latest on-chain settlement readiness snapshot for the current home.
pub fn set_public_settlement(status: Option<PublicSettlementStatus>) {
    *PUBLIC_SETTLEMENT.locked() = status.map(|s| (crate::store::home(), s));
}

/// Returns the cached on-chain settlement readiness snapshot for the current home, if any.
pub fn public_settlement() -> Option<PublicSettlementStatus> {
    let here = crate::store::home();
    PUBLIC_SETTLEMENT
        .locked()
        .as_ref()
        .and_then(|(home, status)| (*home == here).then(|| status.clone()))
}

/// Validates second-RPC (`check_rpc`) readiness for a public peer on a live chain.
pub(crate) fn evaluate_public_peer_second_rpc(here: bool, state: (&str, Option<String>)) -> Result<(), String> {
    if here {
        return Ok(());
    }
    match state.0 {
        "missing" | "misnamed" => Err(format!(
            "public peer on remote live chain has second RPC {} (check_rpc required for deposits, registration, and sends)",
            state.0
        )),
        _ => Ok(()),
    }
}

/// Validates a public peer's observed on-chain settlement invariants (active agent grant, spendable deposit, gas floor).
pub(crate) fn evaluate_public_peer_settlement(st: &PublicSettlementStatus) -> Result<(), String> {
    if let Some(err) = &st.probe_error {
        return Err(format!("public peer on-chain settlement probe failed: {err}"));
    }
    if st.agent_cap_usdc <= 0.0 {
        return Err("public peer 'Public callers' key has no active on-chain grant (cap=0) in LeanSettlement".into());
    }
    if st.spendable_deposit_usdc <= 0.0 {
        return Err("public peer has zero spendable USDC deposit in LeanSettlement".into());
    }
    if st.wallet_gas_usdc < st.min_gas_usdc {
        return Err(format!(
            "public peer native gas ({:.4} USDC) is below write floor ({:.4} USDC)",
            st.wallet_gas_usdc, st.min_gas_usdc
        ));
    }
    Ok(())
}

/// Refreshes cached on-chain public-peer settlement readiness (grant, LeanSettlement deposit, gas) for `health::of`.
/// Fails closed on any local/RPC error so a previously cached healthy status never lingers after a fault.
pub async fn refresh_public_settlement(n: &Node) {
    if !crate::remote::public_home() {
        set_public_settlement(None);
        return;
    }
    let min_gas_usdc = crate::store::load_settings().gas_reserve_usdc.max(crate::store::GAS_RESERVE_USDC);
    let fail_closed = |why: String| {
        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 0.0,
            spendable_deposit_usdc: 0.0,
            wallet_gas_usdc: 0.0,
            min_gas_usdc,
            probe_error: Some(why),
        }));
    };
    let r = crate::remote::Remote::load();
    let Some(arrival) = r.arrival() else {
        fail_closed("public peer has no valid gateway host".into());
        return;
    };
    let keys_list = crate::remote::live_keys(&arrival);
    let Some(public_agent) = keys_list.first() else {
        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 0.0,
            spendable_deposit_usdc: 0.0,
            wallet_gas_usdc: 0.0,
            min_gas_usdc,
            probe_error: None,
        }));
        return;
    };
    let keys = match n.key() {
        Ok(k) => k,
        Err(e) => {
            fail_closed(format!("root key unavailable: {e}"));
            return;
        }
    };
    let payer = match chain::owner_address(keys) {
        Ok(addr) => addr,
        Err(e) => {
            fail_closed(format!("owner address unavailable: {e}"));
            return;
        }
    };
    let (grant_res, spend_res, bal_opt) = tokio::join!(
        chain::own_grant(&n.chain, keys, public_agent.index),
        chain::spendable_usdc(&n.chain, payer),
        chain::wallet_token_balances(&n.chain, keys),
    );
    let mut probe_error = None;
    let agent_cap_usdc = match grant_res {
        Ok((Some((cap, exp)), false)) if exp == 0 || exp > crate::store::now() => cap,
        Ok(_) => 0.0,
        Err(e) => {
            probe_error = Some(e);
            0.0
        }
    };
    let spendable_deposit_usdc = match spend_res {
        Ok(v) => v,
        Err(e) => {
            if probe_error.is_none() {
                probe_error = Some(e);
            }
            0.0
        }
    };
    let wallet_gas_usdc = match bal_opt {
        Some((_, _, native)) => chain::gas_f(native),
        None => {
            if probe_error.is_none() {
                probe_error = Some("unable to read wallet native gas balance".into());
            }
            0.0
        }
    };
    set_public_settlement(Some(PublicSettlementStatus {
        agent_cap_usdc,
        spendable_deposit_usdc,
        wallet_gas_usdc,
        min_gas_usdc,
        probe_error,
    }));
}

fn public_peer(n: &Node) -> Result<String, String> {
    let r = crate::remote::Remote::load();
    crate::remote::public_mainnet_gate(&r.gateway, Some(n))?;
    let arrival = r.arrival().ok_or_else(|| "public peer has no valid gateway host".to_string())?;
    if crate::remote::live_keys(&arrival).is_empty() {
        return Err("public peer is missing its local 'Public callers' key".into());
    }
    if n.chain.network().is_some() {
        evaluate_public_peer_second_rpc(crate::rpc::chain_is_here(), crate::rpc::second_rpc_state())?;
    }
    if let Some(st) = public_settlement() {
        evaluate_public_peer_settlement(&st)?;
    } else if n.chain.network().is_some() && !crate::rpc::chain_is_here() && n.chain.deployed().is_ok() {
        return Err("public peer on-chain settlement readiness not yet verified (awaiting grant, deposit, and gas check)".into());
    }
    Ok("public peer ready".into())
}

/// Whether the node is on the network now (`link::on_network`): it has joined, on its own wallet or by a linked one,
/// and its owner keeps it on. A local node joins nothing.
fn on_network(n: &Node) -> bool {
    let Some(me) = n.key().ok().and_then(|k| chain::owner_address(k).ok()) else { return false };
    crate::link::on_network_since(&format!("{me:#x}")).is_some() && crate::network_on()
}

/// What must be ready before the node joins the peer network: that it is on the network, its chain, Settlement, and its
/// root key. Else the first that isn't, and why.
pub fn to_join(n: &Node) -> Result<(), String> {
    if !on_network(n) {
        return Err(LOCAL.into());
    }
    chain_up(n).map_err(|e| format!("waiting for the chain: {e}"))?;
    settlement(n).map_err(|e| format!("waiting for Settlement: {e}"))?;
    keys(n).map_err(|e| format!("waiting for the root key: {e}"))?;
    Ok(())
}

/// `detail` with every address taken out: a wallet or contract address (`0x` and 40 or more hex digits) and a web
/// address (which can carry a provider's key). What answers without a token names no identity, whatever a check's
/// error happened to say.
fn unnamed(detail: &str) -> String {
    detail
        .split(' ')
        .map(|w| {
            let bare = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            let hex = bare.strip_prefix("0x").or_else(|| bare.strip_prefix("0X")).is_some_and(|h| h.len() >= 40 && h.chars().all(|c| c.is_ascii_hexdigit()));
            if hex || w.contains("://") {
                "[an address]"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where the node stands now.
pub fn of(n: &Node) -> Health {
    // A local node needs no chain (R1.35): while it is off the network, the chain and Settlement are said, never awaited.
    // A headless/unchosen live-chain mismatch is always surfaced so misconfigured daemons never report ready.
    let local = !on_network(n);
    let has_chain_mismatch = chain_mismatch_error().is_some();
    let needed = |r: Result<String, String>| match r {
        Err(e) if local => Ok(format!("not needed while the node is off the network ({e})")),
        r => r,
    };
    let chain_res = if has_chain_mismatch {
        chain_up(n)
    } else {
        needed(chain_up(n))
    };
    let mut raw_checks: Vec<(&'static str, Check)> = vec![
        ("chain", check(chain_res)),
        ("settlement", check(needed(settlement(n)))),
        ("keys", check(keys(n))),
        ("identity", check(identity(n))),
        ("network", check(network(n))),
    ];
    if crate::remote::public_home() {
        raw_checks.push(("public_peer", check(public_peer(n))));
    }
    let checks: BTreeMap<&'static str, Check> = raw_checks
        .into_iter()
        .map(|(k, c)| (k, Check { detail: unnamed(&c.detail), ..c }))
        .collect();
    let stamp = binary_stamp();
    Health {
        alive: true,
        ready: checks.values().all(|c| c.ok),
        version: stamp.version.clone(),
        git_sha: stamp.git_sha.clone(),
        binary_sha: stamp.binary_sha.clone(),
        checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::Shared;
    use crate::{arc, store, testchain};
    use std::sync::Arc;

    /// A node whose chain hasn't started is alive and not ready, and says what it waits for; the key and the identity
    /// it holds are ready already.
    #[test]
    fn a_node_whose_chain_has_not_started_is_alive_but_not_ready() {
        let _home = store::scratch_home("health-start");
        testchain::keep_local();
        let n = testchain::node("health");
        let h = of(&n);
        assert!(h.alive && h.ready, "a local node needs no chain to be ready: {h:?}");
        assert!(h.checks["chain"].detail.starts_with("not needed while the node is off the network"), "{h:?}");
        assert!(h.checks["keys"].ok && h.checks["identity"].ok, "{h:?}");
        assert!(h.checks["identity"].detail.ends_with("this node's own wallet on Arc"), "{h:?}");
        assert_eq!(to_join(&n).unwrap_err(), LOCAL, "kept off the network: the node is local");
        assert!(h.checks["network"].ok, "local is a node's ready state off the network");
        // The peer network on, with no sign-in: the node is on the network with its own wallet (spec §86).
        store::save_settings(&crate::terms::acknowledged(store::load_settings(), false)).unwrap();
        assert!(crate::link::load(&crate::identity(&n).unwrap().address).is_none(), "no wallet linked");
        let h = of(&n);
        assert!(h.alive && !h.ready, "on the network, it waits for its chain");
        assert!(!h.checks["chain"].ok && !h.checks["settlement"].ok);
        assert!(to_join(&n).unwrap_err().contains("waiting for the chain"));
        // Waiting on the Keychain: not ready on the key either.
        *n.identity.writing() = None;
        assert!(!of(&n).checks["keys"].ok && !of(&n).checks["identity"].ok);
    }

    /// A node on a live network with no Settlement on it: its chain answers, and it is alive but not ready. Its health
    /// says so over its port, and it never joins the peer network, so it announces and serves nothing, until
    /// Settlement is there. `cargo test -p unbrowse-node-app no_settlement -- --ignored` (needs Anvil).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs Anvil"]
    async fn a_node_with_no_settlement_is_alive_but_not_ready_and_does_not_serve() {
        let _one = testchain::one_at_a_time().await;
        let home = testchain::home("health-no-settlement");
        let anvil = testchain::Anvil::start(arc::ARC_TESTNET.chain_id).await;
        let _env = testchain::Env::set(&[("UNBROWSE_CHAIN", "arc-testnet".into()), ("UNBROWSE_RPC", anvil.url())]);
        let n = testchain::node("no-settlement");
        let started = n.clone();
        tokio::time::timeout(std::time::Duration::from_secs(30), crate::start_chain(&started)).await.expect("the chain answers");
        // Signed in: the chain and Settlement are what it needs now.
        testchain::sign_in(&n);

        let h = of(&n);
        assert!(h.alive && !h.ready, "{h:?}");
        assert!(h.checks["chain"].ok, "{h:?}");
        assert!(!h.checks["settlement"].ok, "{h:?}");
        assert!(to_join(&n).unwrap_err().contains("waiting for Settlement"));

        // Over the node's own port, as a probe reads it.
        let port = testchain::free_port();
        let served = n.clone();
        let h2 = home.clone();
        tokio::spawn(async move {
            store::use_home(&h2);
            let _ = crate::api::serve(served, port, "owner".into()).await;
        });
        let url = format!("http://127.0.0.1:{port}/v1/health");
        let mut answer = None;
        for _ in 0..50 {
            if let Ok(r) = reqwest::get(&url).await {
                answer = Some((r.status(), r.json::<serde_json::Value>().await.unwrap()));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let (status, body) = answer.expect("the node answers its health");
        assert!(status.is_success());
        assert_eq!((body["alive"].clone(), body["ready"].clone()), (serde_json::json!(true), serde_json::json!(false)), "{body}");
        assert_eq!(body["checks"]["settlement"]["ok"], serde_json::json!(false), "{body}");

        // It doesn't join, so nothing is announced or served, however long it waits.
        let joining = Arc::clone(&n);
        assert!(tokio::time::timeout(std::time::Duration::from_secs(5), crate::join_peers(joining, port)).await.is_err(), "join_peers returned");
        assert!(n.net.get().is_none(), "joined the peer network with no Settlement");
        crate::chain::forget_live();
    }

    /// What answers without a token names no identity: not the node's wallet, nor an address a check's error carries,
    /// nor the RPC the chain is read through.
    #[test]
    fn health_names_no_address() {
        let _home = store::scratch_home("health-names");
        testchain::keep_local();
        let n = testchain::node("health-names");
        let me = format!("{:#x}", chain::owner_address(n.key().unwrap()).unwrap());
        let said = serde_json::to_string(&of(&n)).unwrap().to_ascii_lowercase();
        assert!(!said.contains(&me[2..].to_ascii_lowercase()), "{said}");
        *JOIN_ERROR.locked() = Some(format!("fund {me} with USDC at https://rpc.example/v2/secret-key first"));
        let unnamed = unnamed(JOIN_ERROR.locked().as_deref().unwrap());
        *JOIN_ERROR.locked() = None;
        assert!(!unnamed.contains(&me) && !unnamed.contains("secret-key"), "{unnamed}");
        assert!(unnamed.starts_with("fund [an address] with USDC"), "{unnamed}");
    }

    /// `GET /v1/health` stamps the running binary's version and SHA-256 digest in both HTTP response headers and
    /// JSON body so stale orphan binaries on live ports are immediately detectable.
    #[tokio::test(flavor = "multi_thread")]
    async fn health_endpoint_stamps_version_and_binary_sha_headers_and_body() {
        let _home = store::scratch_home("health-binary-stamp");
        testchain::keep_local();
        let n = testchain::node("health-stamp");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind port");
        let port = listener.local_addr().unwrap().port();
        let app = crate::api::router(n, port, "owner-token".into());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let resp = reqwest::get(format!("http://127.0.0.1:{port}/v1/health")).await.expect("health response");
        assert!(resp.status().is_success());
        let hdr_ver = resp.headers().get("x-unbrowse-version").and_then(|v| v.to_str().ok()).map(str::to_string);
        let hdr_sha = resp.headers().get("x-unbrowse-binary-sha").and_then(|v| v.to_str().ok()).map(str::to_string);
        let body: serde_json::Value = resp.json().await.expect("health json");
        server.abort();

        assert_eq!(hdr_ver.as_deref(), Some(env!("CARGO_PKG_VERSION")), "x-unbrowse-version header must match crate version");
        assert!(
            hdr_sha.as_deref().is_some_and(|s| s.starts_with("sha256:") && s.len() == 71),
            "x-unbrowse-binary-sha header must carry sha256:<64 hex>, got {hdr_sha:?}"
        );
        assert_eq!(body["version"].as_str(), Some(env!("CARGO_PKG_VERSION")), "health body missing version: {body}");
        assert_eq!(body["binary_sha"].as_str(), hdr_sha.as_deref(), "health body binary_sha must match header: {body}");
        assert!(
            verify_running_binary_stamp(binary_stamp(), hdr_sha.as_deref(), hdr_ver.as_deref()).is_ok(),
            "matching stamp must pass verification"
        );
    }

    #[test]
    fn stale_orphan_binary_stamp_is_rejected() {
        let expected = BinaryStamp {
            version: "0.1.0".into(),
            git_sha: "abc123def456".into(),
            binary_sha: "sha256:0000000000000000000000000000000000000000000000000000000000000001".into(),
        };
        assert!(verify_running_binary_stamp(&expected, Some(&expected.binary_sha), Some("0.1.0")).is_ok());
        let missing = verify_running_binary_stamp(&expected, None, Some("0.1.0")).unwrap_err();
        assert!(missing.contains("stale orphan binary"), "{missing}");
        let mismatch = verify_running_binary_stamp(
            &expected,
            Some("sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"),
            Some("0.1.0"),
        )
        .unwrap_err();
        assert!(mismatch.contains("stale orphan binary"), "{mismatch}");
        let old_ver = verify_running_binary_stamp(&expected, Some(&expected.binary_sha), Some("0.0.9")).unwrap_err();
        assert!(old_ver.contains("stale orphan binary"), "{old_ver}");
        // Unknown / unavailable digests must fail closed and never match `"unknown" == "unknown"`.
        let unknown_expected = BinaryStamp {
            version: "0.1.0".into(),
            git_sha: "unknown".into(),
            binary_sha: "unknown".into(),
        };
        assert!(verify_running_binary_stamp(&unknown_expected, Some("unknown"), Some("0.1.0")).is_err());
        assert!(verify_running_binary_stamp(&expected, Some("unknown"), Some("0.1.0")).is_err());
    }

    /// When a headless node stays on `arc-testnet` under an `arc-mainnet` build because `offer_chain` could not prompt
    /// an owner, `health::of` must fail loud (`chain.ok == false`, `ready == false`) until `chain::pick` resolves it.
    #[tokio::test]
    async fn headless_offer_chain_mismatch_degrades_health_and_clears_on_pick() {
        let _home = store::scratch_home("health-headless-chain-mismatch");
        testchain::keep_local();
        let mut s = store::load_settings();
        s.chain = "arc-testnet".into();
        s.chain_chosen = false;
        store::save_settings(&s).unwrap();

        crate::owner_dialog::answer_in_test(None);
        let (_, moved) = chain::offer_chain("arc-mainnet", None).await.expect("offered mainnet");
        assert!(!moved);

        let n = testchain::node("health-mismatch");
        let h = of(&n);
        assert!(!h.ready, "headless chain mismatch must degrade readiness: {h:?}");
        assert!(!h.checks["chain"].ok, "chain check must be unhealthy on headless mismatch: {h:?}");
        assert!(
            h.checks["chain"].detail.contains("arc-testnet") && h.checks["chain"].detail.contains("arc-mainnet"),
            "chain detail must explain mismatch: {}",
            h.checks["chain"].detail
        );

        chain::pick("arc-mainnet").unwrap();
        let h2 = of(&n);
        assert!(h2.checks["chain"].ok && h2.ready, "picking arc-mainnet must clear headless mismatch: {h2:?}");
    }

    /// A public peer surfaces a dedicated `public_peer` health check enforcing the production mainnet gate and local
    /// `"Public callers"` key presence.
    #[test]
    fn public_peer_health_enforces_mainnet_and_local_key() {
        let _one = testchain::one_at_a_time_blocking();
        let _home = store::scratch_home("health-public-peer-guard");
        testchain::keep_local();
        chain::pick("arc-testnet").unwrap();
        crate::remote::turn_on_as("https://unbrowse.ai", true).unwrap();

        let n = testchain::node("health-public");
        let h = of(&n);
        let pp = h.checks.get("public_peer").expect("public_peer check must be present on public homes");
        assert!(!pp.ok && !h.ready, "off-mainnet public peer on prod gateway must be unhealthy: {h:?}");
        assert!(pp.detail.contains("arc-mainnet"), "detail should mention arc-mainnet: {}", pp.detail);

        // Moving to arc-mainnet without a local "Public callers" key must still fail closed.
        chain::pick("arc-mainnet").unwrap();
        let h_no_key = of(&n);
        let pp_no_key = h_no_key.checks.get("public_peer").expect("public_peer check");
        assert!(!pp_no_key.ok && !h_no_key.ready, "missing local Public callers key must be unhealthy: {h_no_key:?}");

        // Second-RPC enforcement on remote live chains.
        assert!(evaluate_public_peer_second_rpc(false, ("missing", Some("no check_rpc".into()))).is_err());
        assert!(evaluate_public_peer_second_rpc(false, ("misnamed", Some("bad url".into()))).is_err());
        assert!(evaluate_public_peer_second_rpc(false, ("named", None)).is_ok());
        assert!(evaluate_public_peer_second_rpc(true, ("not needed", None)).is_ok());

        // Provision local "Public callers" key and exercise on-chain settlement invariants via `of(&n)`.
        let keys = n.key().expect("node key");
        crate::agents::create_for_gateway(keys, "Public callers", 5.0, 3650, "public@unbrowse.ai").unwrap();

        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 0.0,
            spendable_deposit_usdc: 10.0,
            wallet_gas_usdc: 1.0,
            min_gas_usdc: 0.25,
            probe_error: None,
        }));
        let h_no_grant = of(&n);
        assert!(!h_no_grant.checks["public_peer"].ok && !h_no_grant.ready, "cap=0 must fail closed: {h_no_grant:?}");
        assert!(h_no_grant.checks["public_peer"].detail.contains("cap=0"));

        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 5.0,
            spendable_deposit_usdc: 0.0,
            wallet_gas_usdc: 1.0,
            min_gas_usdc: 0.25,
            probe_error: None,
        }));
        let h_no_dep = of(&n);
        assert!(!h_no_dep.checks["public_peer"].ok && !h_no_dep.ready, "zero deposit must fail closed: {h_no_dep:?}");
        assert!(h_no_dep.checks["public_peer"].detail.contains("deposit"));

        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 5.0,
            spendable_deposit_usdc: 10.0,
            wallet_gas_usdc: 0.05,
            min_gas_usdc: 0.25,
            probe_error: None,
        }));
        let h_low_gas = of(&n);
        assert!(!h_low_gas.checks["public_peer"].ok && !h_low_gas.ready, "low gas must fail closed: {h_low_gas:?}");
        assert!(h_low_gas.checks["public_peer"].detail.contains("gas"));

        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 5.0,
            spendable_deposit_usdc: 10.0,
            wallet_gas_usdc: 1.0,
            min_gas_usdc: 0.25,
            probe_error: Some("rpc timeout".into()),
        }));
        let h_probe_err = of(&n);
        assert!(!h_probe_err.checks["public_peer"].ok && !h_probe_err.ready, "probe error must fail closed: {h_probe_err:?}");

        set_public_settlement(Some(PublicSettlementStatus {
            agent_cap_usdc: 5.0,
            spendable_deposit_usdc: 10.0,
            wallet_gas_usdc: 1.0,
            min_gas_usdc: 0.25,
            probe_error: None,
        }));
        let h_ok = of(&n);
        assert!(h_ok.checks["public_peer"].ok && h_ok.ready, "healthy public peer must pass: {h_ok:?}");
        set_public_settlement(None);
    }

    /// `refresh_public_settlement` must overwrite a stale healthy snapshot with a fail-closed error when `n.key()` or
    /// `r.arrival()` fails later, never leaving stale healthy readiness cached.
    #[tokio::test]
    async fn refresh_public_settlement_overwrites_stale_healthy_cache_on_error() {
        let _one = testchain::one_at_a_time().await;
        let _home = store::scratch_home("health-public-settlement-stale-overwrite");
        testchain::keep_local();
        chain::pick("arc-mainnet").unwrap();
        crate::remote::turn_on_as("https://unbrowse.ai", true).unwrap();

        let n = testchain::node("health-public-stale");
        let keys = n.key().expect("node key");
        crate::agents::create_for_gateway(keys, "Public callers", 5.0, 3650, "public@unbrowse.ai").unwrap();

        let healthy = PublicSettlementStatus {
            agent_cap_usdc: 5.0,
            spendable_deposit_usdc: 10.0,
            wallet_gas_usdc: 1.0,
            min_gas_usdc: 0.25,
            probe_error: None,
        };
        set_public_settlement(Some(healthy.clone()));
        assert!(of(&n).checks["public_peer"].ok, "baseline healthy snapshot");

        // Lock root key so `n.key()` fails: stale healthy cache MUST be overwritten fail-closed.
        *n.identity.writing() = None;
        refresh_public_settlement(&n).await;
        let after_key_err = public_settlement().expect("fail-closed snapshot must be written");
        assert!(after_key_err.probe_error.is_some(), "expected probe_error on key failure: {after_key_err:?}");
        assert!(!of(&n).checks["public_peer"].ok, "public_peer must fail closed after key error");

        // Restore healthy snapshot, then corrupt gateway host so `r.arrival()` is None: MUST overwrite fail-closed.
        set_public_settlement(Some(healthy));
        let mut r = crate::remote::Remote::load();
        r.gateway = "not-a-url".into();
        store::write_json(&store::home().join("remote.json"), &unbrowse_files::REMOTE, &r).unwrap();
        refresh_public_settlement(&n).await;
        let after_host_err = public_settlement().expect("fail-closed snapshot must be written");
        assert!(after_host_err.probe_error.is_some(), "expected probe_error on invalid gateway: {after_host_err:?}");
        set_public_settlement(None);
    }
}
