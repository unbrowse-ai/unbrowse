//! Free route sync between nodes linked to the same owner wallet (`/unbrowse/owner/1`).
//!
//! One owner's nodes (for example, an always-on Steam Deck indexing node and a laptop node)
//! exchange learned routes over the libp2p peer network with zero fee and no marketplace listing.
//! Both ends mutually verify:
//! 1. Each node has a locally sealed owner wallet link (`link::confirmed`).
//! 2. The other node's EIP-191 owner link (`link::verify`) matches the same owner wallet.
//! 3. The other node's own secp256k1 key signed the peer IDs, fresh timestamp, and payload digest.
//!
//! Standing local routes (`route.stands()`) are never overwritten during a pull.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unbrowse_net::{Multiaddr, Net, Owner, PeerId};

use crate::{link, store, Node};

/// Freshness window for signed owner-sync asks and replies (seconds).
const MAX_SKEW_SECS: u64 = 300;
/// Timeout for a single owner-sync RPC over libp2p.
const RPC_TIMEOUT: Duration = Duration::from_secs(20);

/// Portable owner link carried inside an ask or reply.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProofLink {
    pub owner: String,
    pub nonce: String,
    pub signature: String,
}

/// Signed identity proof binding a node's wallet link to a libp2p peer pair, timestamp, and payload hash.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proof {
    pub node: String,
    pub link: ProofLink,
    pub from_peer: String,
    pub to_peer: String,
    pub ts: u64,
    pub digest: String,
    pub sig: String,
}

/// What the asking node wants from its owner's sibling node.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "want", rename_all = "snake_case")]
pub enum Want {
    List,
    Fetch { id: String },
}

/// Wire request on `/unbrowse/owner/1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ask {
    pub proof: Proof,
    pub body: Want,
}

/// Lightweight summary of one route returned by `Want::List`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RouteSummary {
    pub id: String,
    pub site: String,
    pub method: String,
    pub path: String,
    pub what: String,
    pub learned_at: u64,
}

/// Payload of a reply on `/unbrowse/owner/1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplyBody {
    List { routes: Vec<RouteSummary> },
    Route { route: Box<store::Route> },
}

/// Wire reply on `/unbrowse/owner/1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reply {
    pub proof: Proof,
    pub body: ReplyBody,
}

/// Result of pulling routes from one sibling node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub synced: usize,
    pub skipped: usize,
    pub remote_total: usize,
}

fn digest_of<T: Serialize>(body: &T) -> Result<String, String> {
    let bytes = serde_json::to_vec(body).map_err(|e| format!("encode body: {e}"))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

fn proof_message(node: &str, from_peer: &str, to_peer: &str, ts: u64, digest: &str) -> String {
    format!("unbrowse owner sync v1\nnode: {}\nfrom: {from_peer}\nto: {to_peer}\nts: {ts}\ndigest: {digest}", node.to_lowercase())
}

#[cfg(test)]
fn in_home<R>(home: Option<&Path>, f: impl FnOnce() -> R) -> R {
    match home {
        Some(h) => {
            let prev = store::home();
            store::use_home(h);
            let out = f();
            store::use_home(&prev);
            out
        }
        None => f(),
    }
}

#[cfg(not(test))]
fn in_home<R>(_home: Option<&Path>, f: impl FnOnce() -> R) -> R {
    f()
}

/// Serves `/unbrowse/owner/1` asks from sibling nodes linked to the same confirmed owner wallet.
pub struct Serve {
    node: Arc<Node>,
    me_peer: PeerId,
    home: Option<PathBuf>,
}

impl Serve {
    pub fn new(node: Arc<Node>, me_peer: PeerId) -> Self {
        Self { node, me_peer, home: None }
    }

    #[cfg(test)]
    pub fn with_home(node: Arc<Node>, me_peer: PeerId, home: PathBuf) -> Self {
        Self { node, me_peer, home: Some(home) }
    }
}

fn make_proof(node: &Arc<Node>, from_peer: PeerId, to_peer: PeerId, digest: &str, home: Option<&Path>) -> Result<(String, Proof), String> {
    use alloy::signers::SignerSync;
    let keys = node.key()?;
    let me = crate::identity(node)?.address;
    let (owner_addr, l) = in_home(home, || {
        let confirmed = link::confirmed(keys).ok_or_else(|| "this node has no confirmed owner wallet link".to_string())?;
        let l = link::load(&me).ok_or_else(|| "this node has no valid owner link file".to_string())?;
        Ok::<_, String>((confirmed.to_checksum(None), l))
    })?;
    let ts = store::now();
    let from_s = from_peer.to_string();
    let to_s = to_peer.to_string();
    let msg = proof_message(&me, &from_s, &to_s, ts, digest);
    let sig = crate::chain::owner_signer(keys)?.sign_message_sync(msg.as_bytes()).map_err(|e| format!("sign owner sync proof: {e}"))?;
    Ok((
        owner_addr,
        Proof {
            node: me,
            link: ProofLink { owner: l.owner, nonce: l.nonce, signature: l.signature },
            from_peer: from_s,
            to_peer: to_s,
            ts,
            digest: digest.to_string(),
            sig: format!("0x{}", hex::encode(sig.as_bytes())),
        },
    ))
}

fn verify_proof(
    expected_owner: &str,
    expected_from_peer: PeerId,
    expected_to_peer: PeerId,
    expected_digest: &str,
    proof: &Proof,
) -> Result<(), String> {
    if proof.from_peer != expected_from_peer.to_string() {
        return Err("owner sync proof peer mismatch".into());
    }
    if proof.to_peer != expected_to_peer.to_string() {
        return Err("owner sync proof target peer mismatch".into());
    }
    if proof.digest != expected_digest {
        return Err("owner sync proof payload digest mismatch".into());
    }
    if store::now().abs_diff(proof.ts) > MAX_SKEW_SECS {
        return Err("owner sync proof timestamp expired".into());
    }
    link::verify(&proof.node, &proof.link.owner, &proof.link.nonce, &proof.link.signature)
        .map_err(|e| format!("invalid owner link: {e}"))?;
    if !proof.link.owner.eq_ignore_ascii_case(expected_owner) {
        return Err("different owner wallet: refused".into());
    }
    let expected_node: alloy::primitives::Address = proof.node.parse().map_err(|_| "invalid node address in proof".to_string())?;
    let msg = proof_message(&proof.node, &proof.from_peer, &proof.to_peer, proof.ts, &proof.digest);
    let recovered = link::signer_of(&msg, &proof.sig).map_err(|e| format!("invalid node signature: {e}"))?;
    if recovered != expected_node {
        return Err("owner sync proof signature does not match node address".into());
    }
    Ok(())
}

impl Owner for Serve {
    fn answer(&self, from: PeerId, ask_bytes: Vec<u8>) -> BoxFuture<'static, Result<Vec<u8>, String>> {
        let node = self.node.clone();
        let me_peer = self.me_peer;
        let home = self.home.clone();
        Box::pin(async move {
            let ask: Ask = serde_json::from_slice(&ask_bytes).map_err(|e| format!("bad owner sync ask: {e}"))?;
            let ask_digest = digest_of(&ask.body)?;
            let my_owner = in_home(home.as_deref(), || {
                let keys = node.key()?;
                link::confirmed(keys)
                    .map(|a| a.to_checksum(None))
                    .ok_or_else(|| "this node has no confirmed owner wallet link".to_string())
            })?;
            verify_proof(&my_owner, from, me_peer, &ask_digest, &ask.proof)?;

            let body = match ask.body {
                Want::List => {
                    let routes = in_home(home.as_deref(), || {
                        store::load_routes()
                            .into_iter()
                            .filter(|r| r.fetched.is_none())
                            .map(|r| RouteSummary {
                                id: r.id,
                                site: r.site,
                                method: r.method,
                                path: r.path,
                                what: r.what,
                                learned_at: r.learned_at,
                            })
                            .collect()
                    });
                    ReplyBody::List { routes }
                }
                Want::Fetch { id } => {
                    let mut route = in_home(home.as_deref(), || store::load_route(&id))
                        .ok_or_else(|| format!("route {id} not found"))?;
                    // Strip local listing/yours/fetched markers so the sibling stores a clean local copy.
                    route.listing = None;
                    route.yours = false;
                    route.fetched = None;
                    ReplyBody::Route { route: Box::new(route) }
                }
            };

            let reply_digest = digest_of(&body)?;
            let (_, proof) = make_proof(&node, me_peer, from, &reply_digest, home.as_deref())?;
            serde_json::to_vec(&Reply { proof, body }).map_err(|e| format!("encode owner sync reply: {e}"))
        })
    }
}

/// Pulls routes from a sibling node (`peer`) over `/unbrowse/owner/1` for free,
/// verifying mutual owner-wallet links and never overwriting standing local routes.
pub async fn pull_from_peer(node: &Arc<Node>, net: &Net, peer: PeerId, addrs: Vec<Multiaddr>) -> Result<SyncReport, String> {
    pull_from_peer_in(node, net, peer, addrs, None).await
}

async fn send_owner_ask(
    node: &Arc<Node>,
    net: &Net,
    peer: PeerId,
    addrs: Vec<Multiaddr>,
    want: Want,
    home: Option<&Path>,
) -> Result<ReplyBody, String> {
    let me_peer = net.peer_id();
    let ask_digest = digest_of(&want)?;
    let (my_owner, proof) = make_proof(node, me_peer, peer, &ask_digest, home)?;
    let raw = serde_json::to_vec(&Ask { proof, body: want }).map_err(|e| format!("encode owner sync ask: {e}"))?;
    let reply_bytes = net.ask_owner(peer, addrs, raw, RPC_TIMEOUT).await?;
    let reply: Reply = serde_json::from_slice(&reply_bytes).map_err(|e| format!("bad owner sync reply: {e}"))?;
    let reply_digest = digest_of(&reply.body)?;
    verify_proof(&my_owner, peer, me_peer, &reply_digest, &reply.proof)?;
    Ok(reply.body)
}

pub async fn pull_from_peer_in(
    node: &Arc<Node>,
    net: &Net,
    peer: PeerId,
    addrs: Vec<Multiaddr>,
    home: Option<&Path>,
) -> Result<SyncReport, String> {
    let routes = match send_owner_ask(node, net, peer, addrs.clone(), Want::List, home).await? {
        ReplyBody::List { routes } => routes,
        ReplyBody::Route { .. } => return Err("unexpected route reply for list ask".into()),
    };

    let mut report = SyncReport { synced: 0, skipped: 0, remote_total: routes.len() };
    for summary in routes {
        let skip = in_home(home, || {
            store::load_route(&summary.id).is_some_and(|local| local.stands() || local.learned_at >= summary.learned_at)
        });
        if skip {
            report.skipped += 1;
            continue;
        }
        let mut route = match send_owner_ask(node, net, peer, addrs.clone(), Want::Fetch { id: summary.id.clone() }, home).await? {
            ReplyBody::Route { route } => *route,
            ReplyBody::List { .. } => return Err("unexpected list reply for fetch ask".into()),
        };
        route.listing = None;
        route.yours = false;
        route.fetched = None;
        in_home(home, || store::save_route(&route))?;
        report.synced += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alloy::signers::{local::PrivateKeySigner, SignerSync};
    use unbrowse_net::{grind, Claim, Config, Identity, Listing, Listings, Multiaddr, Net, PeerId, Registry, Rules};

    use super::*;

    #[derive(Default)]
    struct EmptyReg;
    impl Registry for EmptyReg {
        async fn identity(&self, _: &str) -> Result<Option<Identity>, String> {
            Ok(None)
        }
        async fn seeds(&self) -> Vec<(PeerId, Multiaddr)> {
            vec![]
        }
    }

    struct NoListings;
    impl Listings for NoListings {
        async fn site(&self, _: &str) -> Vec<Listing> {
            vec![]
        }
    }

    fn test_node(name: &str) -> Arc<Node> {
        let keys = unbrowse_core::MemoryStore::default();
        let id = unbrowse_core::load_or_create(&keys).unwrap();
        Arc::new(Node {
            keys: Box::new(keys),
            identity: std::sync::RwLock::new(Some(Ok(crate::IdentityView { address: id.address.to_checksum(), created: true }))),
            info: crate::NodeInfo { name: name.into(), version: "test".into(), api_port: 0, dev: true },
            walks: crate::learn::Walks::default(),
            chain: crate::chain::Chain::default(),
            chain_error: std::sync::Mutex::new(None),
            events: crate::api::Events::default(),
            net: std::sync::OnceLock::new(),
            share: crate::share::Share::default(),
        })
    }

    fn link_and_seal(node: &Arc<Node>, home: &Path, owner_signer: &PrivateKeySigner) {
        let me = crate::identity(node).unwrap().address;
        let owner = owner_signer.address().to_checksum(None);
        let nonce = "test-nonce-1234";
        let msg = link::message(&me, &owner, nonce);
        let sig = owner_signer.sign_message_sync(msg.as_bytes()).unwrap();
        let l = link::Link {
            owner,
            nonce: nonce.into(),
            signature: format!("0x{}", hex::encode(sig.as_bytes())),
            linked: store::now(),
            seal: None,
            vid: None,
        };
        let sealed = link::seal(node.keys.as_ref(), l).unwrap();
        in_home(Some(home), || {
            store::write_json(&home.join("owner.json"), &unbrowse_files::LINK, &sealed).unwrap();
        });
    }

    fn sample_route(id: &str, site: &str, what: &str, standing: bool) -> store::Route {
        let graph: unbrowse_learn::Graph = serde_json::from_value(serde_json::json!({
            "steps": [{
                "exchange": 0,
                "method": "GET",
                "status": 200,
                "url": format!("https://{site}/search?q={{q}}"),
                "needs_browser": false,
                "fields": [{"loc": {"in": "query", "key": "q"}, "class": "input", "name": "q", "secret": false, "default": "gpu"}]
            }],
            "provisional": false
        }))
        .unwrap();
        let mut r = store::Route::from_graph(id.into(), what.into(), format!("https://{site}/search?q=gpu"), graph).unwrap();
        r.yours = standing;
        r
    }

    async fn start_peer(name: &str, seed: u8, node: &Arc<Node>, home: &Path) -> (Net, PeerId, Vec<Multiaddr>) {
        let rules = Rules { position_bits: 8, nodes_per_identity: 4 };
        let key = grind(name, &[seed; 32], 0, rules.position_bits);
        let me = key.public().to_peer_id();
        let mut cfg = Config::new(Claim { identity: name.into(), index: 0 });
        cfg.listen = vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()];
        cfg.announce_listen = true;
        cfg.rules = rules;
        cfg.owner = unbrowse_net::OwnerDoor(Some(Arc::new(Serve::with_home(node.clone(), me, home.to_path_buf()))));
        let net = Net::start(key, cfg, Arc::new(EmptyReg), Arc::new(NoListings)).await.unwrap();
        let mut addrs = vec![];
        for _ in 0..100 {
            addrs = net.listening().await;
            if !addrs.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        (net, me, addrs)
    }

    /// Two nodes linked to the same confirmed owner wallet sync routes over libp2p for free,
    /// without overwriting a standing local route, and a second pull is idempotent.
    #[test]
    fn same_owner_pulls_routes_free_over_libp2p() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let deck_home = store::scratch_home("owner-sync-deck");
        let laptop_home = store::scratch_home("owner-sync-laptop");
        let owner = PrivateKeySigner::random();

        let deck = test_node("deck");
        let laptop = test_node("laptop");
        link_and_seal(&deck, &deck_home, &owner);
        link_and_seal(&laptop, &laptop_home, &owner);

        in_home(Some(&deck_home), || {
            store::save_route(&sample_route("r-deck-only", "dynacoretech.com", "deck search", false)).unwrap();
            store::save_route(&sample_route("r-shared", "bizgram.com", "deck version", false)).unwrap();
        });
        in_home(Some(&laptop_home), || {
            store::save_route(&sample_route("r-shared", "bizgram.com", "laptop standing version", true)).unwrap();
        });

        rt.block_on(async {
            let (deck_net, deck_peer, deck_addrs) = start_peer("deck", 11, &deck, &deck_home).await;
            let (laptop_net, _, _) = start_peer("laptop", 22, &laptop, &laptop_home).await;

            let report = pull_from_peer_in(&laptop, &laptop_net, deck_peer, deck_addrs.clone(), Some(&laptop_home))
                .await
                .expect("same-owner pull must succeed");
            assert_eq!(report.remote_total, 2, "deck has 2 routes");
            assert_eq!(report.synced, 1, "r-deck-only pulled for free");
            assert_eq!(report.skipped, 1, "standing r-shared skipped");

            in_home(Some(&laptop_home), || {
                let pulled = store::load_route("r-deck-only").expect("pulled route saved locally");
                assert_eq!(pulled.site, "dynacoretech.com");
                assert!(pulled.listing.is_none(), "pulled route is local, not listed");
                let kept = store::load_route("r-shared").expect("standing route kept");
                assert_eq!(kept.what, "laptop standing version", "standing route was not overwritten");
            });

            let second = pull_from_peer_in(&laptop, &laptop_net, deck_peer, deck_addrs, Some(&laptop_home))
                .await
                .expect("second pull succeeds");
            assert_eq!(second.synced, 0, "second pull is idempotent");

            laptop_net.stop().await;
            deck_net.stop().await;
        });

        let _ = std::fs::remove_dir_all(&deck_home);
        let _ = std::fs::remove_dir_all(&laptop_home);
    }

    /// A node linked to a different owner wallet, or an unlinked node, is refused and receives no routes.
    #[test]
    fn different_owner_or_unlinked_node_is_refused() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let deck_home = store::scratch_home("owner-sync-deck-refuse");
        let stranger_home = store::scratch_home("owner-sync-stranger");
        let alice = PrivateKeySigner::random();
        let bob = PrivateKeySigner::random();

        let deck = test_node("deck");
        let stranger = test_node("stranger");
        link_and_seal(&deck, &deck_home, &alice);
        link_and_seal(&stranger, &stranger_home, &bob);

        in_home(Some(&deck_home), || {
            store::save_route(&sample_route("r-secret", "private.example", "alice route", false)).unwrap();
        });

        rt.block_on(async {
            let (deck_net, deck_peer, deck_addrs) = start_peer("deck-ref", 33, &deck, &deck_home).await;
            let (stranger_net, _, _) = start_peer("stranger-ref", 44, &stranger, &stranger_home).await;

            let err = pull_from_peer_in(&stranger, &stranger_net, deck_peer, deck_addrs, Some(&stranger_home))
                .await
                .expect_err("different owner must be refused");
            assert!(err.contains("owner") || err.contains("refused"), "unexpected error: {err}");
            in_home(Some(&stranger_home), || {
                assert!(store::load_route("r-secret").is_none(), "stranger received no route");
            });

            stranger_net.stop().await;
            deck_net.stop().await;
        });

        let _ = std::fs::remove_dir_all(&deck_home);
        let _ = std::fs::remove_dir_all(&stranger_home);
    }
}
