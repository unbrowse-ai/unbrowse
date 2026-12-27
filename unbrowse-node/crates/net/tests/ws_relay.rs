//! WebSocket transport and Circuit Relay v2 with explicit `cfg.announce`:
//! 1. Two registered nodes connect, admit, exchange Kademlia provider records, listings, and bodies over WebSocket.
//! 2. A node with explicit `cfg.announce` (and no AutoNAT `Nat::Public` verdict) enables Circuit Relay v2 and relays
//!    traffic between two peers that cannot dial each other directly.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use unbrowse_net::{
    dialable, grind, Bodies, Claim, Config, Identity, Listing, Listings, Mcp, McpAnswer, McpAsk, McpClient, McpDoor,
    Multiaddr, Net, PeerId, Protocol, Registry, Rules,
};

struct EchoMcp(&'static str);

impl Mcp for EchoMcp {
    fn answer(&self, _from: PeerId, ask: McpAsk) -> BoxFuture<'static, McpAnswer> {
        let tag = self.0;
        Box::pin(async move {
            McpAnswer {
                status: 200,
                headers: vec![("x-node".into(), tag.into())],
                body: ask.body,
            }
        })
    }
}

const RULES: Rules = Rules { position_bits: 8, nodes_per_identity: 4 };
const SITE: &str = "example.com";
const ENTRY_A: &str = "0x0000000000000000000000000000000000000000000000000000000000000001";
const BODY: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const PAID: &[u8] = b"voucher: paid";

#[derive(Default)]
struct Reg {
    ids: Mutex<HashMap<String, Identity>>,
    seeds: Mutex<Vec<String>>,
}

impl Registry for Reg {
    async fn identity(&self, id: &str) -> Result<Option<Identity>, String> {
        Ok(self.ids.lock().unwrap().get(id).cloned())
    }
    async fn seeds(&self) -> Vec<(PeerId, Multiaddr)> {
        let (ids, seeds) = (self.ids.lock().unwrap(), self.seeds.lock().unwrap());
        ids.values()
            .filter(|i| seeds.contains(&i.id))
            .flat_map(|i| i.nodes.iter().flat_map(|(p, a)| a.iter().map(|a| (*p, a.clone()))))
            .collect()
    }
}

struct Own(Vec<Listing>);

impl Listings for Own {
    async fn site(&self, site: &str) -> Vec<Listing> {
        self.0.iter().filter(|l| l.site == site).cloned().collect()
    }
}

#[derive(Default)]
struct Store(HashMap<String, Vec<u8>>);

impl Bodies for Store {
    async fn serve(&self, _: PeerId, content_id: &str, payment: &[u8]) -> Result<Vec<u8>, String> {
        if payment != PAID {
            return Err("the voucher doesn't pay for this body".into());
        }
        self.0.get(content_id).cloned().ok_or_else(|| "no such body here".into())
    }
}

fn anchor(id: &str) -> [u8; 32] {
    let mut a = [0u8; 32];
    a[..id.len().min(32)].copy_from_slice(&id.as_bytes()[..id.len().min(32)]);
    a
}

fn listing(entry: &str, by: &str) -> Listing {
    Listing {
        entry_id: entry.into(),
        site: SITE.into(),
        description: format!("search flights ({by})"),
        contributor: by.into(),
        fee: 0.01,
        signed: None,
    }
}

fn register(reg: &Arc<Reg>, id: &str, peer: PeerId, addrs: Vec<Multiaddr>, seed: bool) {
    let mut ids = reg.ids.lock().unwrap();
    let entry = ids.entry(id.into()).or_insert_with(|| Identity { id: id.into(), anchor: anchor(id), nodes: vec![] });
    entry.nodes.push((peer, addrs));
    if seed {
        reg.seeds.lock().unwrap().push(id.into());
    }
}

#[track_caller]
fn until<T, F: std::future::Future<Output = Option<T>>>(mut f: impl FnMut() -> F) -> impl std::future::Future<Output = T> {
    let at = std::panic::Location::caller();
    async move {
        for _ in 0..300 {
            if let Some(t) = f().await {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out after 30 s waiting at {at}");
    }
}

/// Finds a non-loopback IPv4 interface on this machine so a relay node or reverse proxy can bind an address
/// `reach::dialable` accepts.
fn non_loopback_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?;
    let IpAddr::V4(ip) = sock.local_addr().ok()?.ip() else { return None };
    let probe: Multiaddr = format!("/ip4/{ip}/tcp/1").parse().ok()?;
    dialable(&probe).then_some(ip)
}

/// Finds a non-loopback IPv4 interface on this machine and a free TCP port on it so a relay node can bind and
/// announce an address `reach::dialable` accepts.
fn non_loopback_ws_addr() -> Option<Multiaddr> {
    let ip = non_loopback_ipv4()?;
    let port = TcpListener::bind((ip, 0)).ok()?.local_addr().ok()?.port();
    let addr: Multiaddr = format!("/ip4/{ip}/tcp/{port}/ws").parse().ok()?;
    dialable(&addr).then_some(addr)
}

/// Starts a minimal in-process RFC 1035 UDP DNS responder answering A queries from `records` (lowercase FQDN without
/// trailing dot -> IPv4) and returning empty NOERROR for AAAA or unknown records. Returns a `libp2p::dns` resolver
/// config pointing solely at this server and a join handle that stops on drop/abort.
async fn start_test_dns(
    records: HashMap<String, Ipv4Addr>,
) -> ((hickory_resolver::config::ResolverConfig, hickory_resolver::config::ResolverOpts), tokio::task::JoinHandle<()>) {
    let sock = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = sock.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, peer)) = sock.recv_from(&mut buf).await {
            if len < 12 {
                continue;
            }
            let req = &buf[..len];
            // Parse first question name + qtype + qclass.
            let mut pos = 12;
            let mut labels = Vec::new();
            let mut valid = true;
            while pos < len {
                let llen = req[pos] as usize;
                pos += 1;
                if llen == 0 {
                    break;
                }
                if pos + llen > len {
                    valid = false;
                    break;
                }
                if let Ok(s) = std::str::from_utf8(&req[pos..pos + llen]) {
                    labels.push(s.to_ascii_lowercase());
                } else {
                    valid = false;
                    break;
                }
                pos += llen;
            }
            if !valid || pos + 4 > len {
                continue;
            }
            let qtype = u16::from_be_bytes([req[pos], req[pos + 1]]);
            let qclass = u16::from_be_bytes([req[pos + 2], req[pos + 3]]);
            let qend = pos + 4;
            let name = labels.join(".");
            let answer_ip = (qtype == 1 && qclass == 1).then(|| records.get(&name).copied()).flatten();

            let mut resp = Vec::with_capacity(qend + 16);
            resp.extend_from_slice(&req[0..2]); // ID
            // QR=1, Opcode=0, AA=1, TC=0, RD=req RD, RA=1, RCODE=0 (NOERROR)
            resp.push(0x84 | (req[2] & 0x01));
            resp.push(0x80);
            resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
            resp.extend_from_slice(&(if answer_ip.is_some() { 1u16 } else { 0u16 }).to_be_bytes()); // ANCOUNT
            resp.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
            resp.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
            resp.extend_from_slice(&req[12..qend]); // echo question
            if let Some(ip) = answer_ip {
                resp.extend_from_slice(&[0xc0, 0x0c]); // pointer to question name at offset 12
                resp.extend_from_slice(&1u16.to_be_bytes()); // TYPE A
                resp.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
                resp.extend_from_slice(&60u32.to_be_bytes()); // TTL
                resp.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
                resp.extend_from_slice(&ip.octets());
            }
            let _ = sock.send_to(&resp, peer).await;
        }
    });

    let mut conn = hickory_resolver::config::ConnectionConfig::udp();
    conn.port = port;
    let ns = hickory_resolver::config::NameServerConfig::new(IpAddr::V4(Ipv4Addr::LOCALHOST), true, vec![conn]);
    let rcfg = hickory_resolver::config::ResolverConfig::from_name_servers(vec![ns]);
    let mut ropts = hickory_resolver::config::ResolverOpts::default();
    ropts.attempts = 1;
    ropts.timeout = Duration::from_secs(2);
    ((rcfg, ropts), task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nodes_exchange_records_listings_and_bodies_over_websocket() {
    let reg = Arc::new(Reg::default());
    let recipe = br#"{"method":"GET","url":"https://example.com/api/flights"}"#.to_vec();

    let start_ws = |id: &str, own: Vec<Listing>, bodies: HashMap<String, Vec<u8>>, seed: bool| {
        let reg = reg.clone();
        let id = id.to_string();
        async move {
            let key = grind(&id, &anchor(&id), 0, RULES.position_bits);
            let mut cfg = Config::new(Claim { identity: id.clone(), index: 0 });
            cfg.listen = vec!["/ip4/127.0.0.1/tcp/0/ws".parse().unwrap()];
            cfg.announce_listen = true;
            cfg.rules = RULES;
            let net = Net::start_with_bodies(key, cfg, reg.clone(), Arc::new(Own(own)), Arc::new(Store(bodies))).await.unwrap();
            let addrs = until(|| async { Some(net.listening().await).filter(|a| !a.is_empty()) }).await;
            assert!(addrs.iter().all(|a| a.iter().any(|p| matches!(p, Protocol::Ws(_)))), "expected WS listeners: {addrs:?}");
            register(&reg, &id, net.peer_id(), addrs, seed);
            net
        }
    };

    let provider = start_ws("0xa", vec![listing(ENTRY_A, "0xa")], HashMap::from([(BODY.into(), recipe.clone())]), true).await;
    let seeker = start_ws("0xb", vec![], HashMap::new(), false).await;

    until(|| async {
        let a_ok = provider.table().await.iter().any(|(p, _)| *p == seeker.peer_id());
        let b_ok = seeker.table().await.iter().any(|(p, _)| *p == provider.peer_id());
        (a_ok && b_ok).then_some(())
    })
    .await;

    provider.provide(SITE).await.unwrap();
    provider.provide_body(BODY).await.unwrap();

    let found = until(|| async { Some(seeker.find(SITE).await.ok()?).filter(|f| !f.listings.is_empty()) }).await;
    assert_eq!(found.sources, ["0xa"]);
    assert_eq!(found.listings.iter().map(|l| l.entry_id.as_str()).collect::<Vec<_>>(), [ENTRY_A]);

    let holders = until(|| async { Some(seeker.find_body_providers(BODY).await.ok()?).filter(|h| !h.is_empty()) }).await;
    assert_eq!(holders, [provider.peer_id()]);
    assert_eq!(seeker.fetch_body(provider.peer_id(), BODY, PAID).await, Ok(recipe));

    provider.vanish().await;
    seeker.vanish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_announce_node_relays_traffic_between_peers_that_cannot_dial_directly() {
    let Some(relay_addr) = non_loopback_ws_addr() else {
        eprintln!("skipped: this machine has no non-loopback IPv4 interface");
        return;
    };
    let reg = Arc::new(Reg::default());
    let recipe = br#"{"method":"GET","url":"https://example.com/api/relayed"}"#.to_vec();

    // Relay seed: explicit `cfg.announce` (NOT `announce_listen`), and AutoNAT deferred for an hour so `Nat::Public`
    // is never reached — proving `cfg.announce` alone enables Kademlia server mode and Circuit Relay v2.
    let relay_key = grind("0xr", &anchor("0xr"), 0, RULES.position_bits);
    let mut relay_cfg = Config::new(Claim { identity: "0xr".into(), index: 0 });
    relay_cfg.listen = vec![relay_addr.clone()];
    relay_cfg.announce = vec![relay_addr.clone()];
    relay_cfg.announce_listen = false;
    relay_cfg.probe = Duration::from_secs(3600);
    relay_cfg.rules = RULES;
    let relay = Net::start(relay_key, relay_cfg, reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    until(|| async { Some(relay.listening().await).filter(|a| !a.is_empty()) }).await;
    assert_eq!(relay.published().await, vec![relay_addr.clone()]);
    register(&reg, "0xr", relay.peer_id(), vec![relay_addr.clone()], true);

    // Provider behind NAT: listens on no direct address at all so nobody can dial it directly. AutoNAT quickly
    // concludes `Nat::Private` and `relay_through()` reserves a circuit on `relay`.
    let provider_key = grind("0xa", &anchor("0xa"), 0, RULES.position_bits);
    let mut provider_cfg = Config::new(Claim { identity: "0xa".into(), index: 0 });
    provider_cfg.listen = vec![];
    provider_cfg.announce_listen = false;
    provider_cfg.probe = Duration::from_millis(200);
    provider_cfg.rules = RULES;
    let provider = Net::start_with_bodies(
        provider_key,
        provider_cfg,
        reg.clone(),
        Arc::new(Own(vec![listing(ENTRY_A, "0xa")])),
        Arc::new(Store(HashMap::from([(BODY.into(), recipe.clone())]))),
    )
    .await
    .unwrap();
    // Registered with no direct addresses: the only way to reach `provider` is via `relay`'s circuit.
    register(&reg, "0xa", provider.peer_id(), vec![], false);

    // Wait until `provider` has reserved a circuit through `relay` and published its relayed address.
    let relayed = until(|| async {
        provider
            .published()
            .await
            .into_iter()
            .find(|a| a.iter().any(|p| p == Protocol::P2pCircuit))
    })
    .await;
    assert!(
        relayed.to_string().contains(&format!("/p2p/{}/p2p-circuit", relay.peer_id())),
        "expected circuit through relay {}: {relayed}",
        relay.peer_id()
    );
    assert!(
        provider.listening().await.iter().all(|a| a.iter().any(|p| p == Protocol::P2pCircuit)),
        "provider must have no direct listen address"
    );

    provider.provide(SITE).await.unwrap();
    provider.provide_body(BODY).await.unwrap();
    until(|| async { relay.recorded_site_providers(SITE).await.contains(&provider.peer_id()).then_some(()) }).await;
    until(|| async { relay.recorded_body_providers(BODY).await.contains(&provider.peer_id()).then_some(()) }).await;

    // Seeker behind NAT: also listens on no direct address at all and knows only `relay` from the registry.
    let seeker_key = grind("0xb", &anchor("0xb"), 0, RULES.position_bits);
    let mut seeker_cfg = Config::new(Claim { identity: "0xb".into(), index: 0 });
    seeker_cfg.listen = vec![];
    seeker_cfg.announce_listen = false;
    seeker_cfg.probe = Duration::from_secs(3600);
    seeker_cfg.rules = RULES;
    let seeker = Net::start(seeker_key, seeker_cfg, reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    register(&reg, "0xb", seeker.peer_id(), vec![], false);
    until(|| async { seeker.table().await.iter().any(|(p, _)| *p == relay.peer_id()).then_some(()) }).await;

    // Seeker discovers provider through Kademlia on `relay` and fetches both listings and body over the relayed circuit.
    let found = until(|| async { Some(seeker.find(SITE).await.ok()?).filter(|f| !f.listings.is_empty()) }).await;
    assert_eq!(found.sources, ["0xa"]);
    assert_eq!(found.listings.iter().map(|l| l.entry_id.as_str()).collect::<Vec<_>>(), [ENTRY_A]);

    let holders = until(|| async { Some(seeker.find_body_providers(BODY).await.ok()?).filter(|h| !h.is_empty()) }).await;
    assert_eq!(holders, [provider.peer_id()]);
    assert_eq!(seeker.fetch_body(provider.peer_id(), BODY, PAID).await, Ok(recipe));

    seeker.vanish().await;
    provider.vanish().await;
    relay.vanish().await;
}

/// A valid-looking DNS hostname that resolves to loopback must never be dialed on a live network
/// (`announce_listen == false`), over either plain TCP or WebSocket, while devnet mode (`announce_listen == true`)
/// keeps its loopback exception.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dns_resolving_to_loopback_is_rejected_on_live_network_and_allowed_on_devnet() {
    let (dns_cfg, dns_task) = start_test_dns(HashMap::from([("loopback.example".into(), Ipv4Addr::LOCALHOST)])).await;

    // Raw loopback TCP probe listener counting whether any live-mode dial ever opens a socket to 127.0.0.1.
    let probe = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let probe_port = probe.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let probe_task = tokio::spawn(async move {
        while let Ok((_stream, _)) = probe.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        }
    });

    // Register a seed with public-looking DNS names (both plain TCP and WS) that resolve to 127.0.0.1.
    let reg = Arc::new(Reg::default());
    let fake_seed_key = grind("0xs", &anchor("0xs"), 0, RULES.position_bits);
    let fake_seed_peer = fake_seed_key.public().to_peer_id();
    register(
        &reg,
        "0xs",
        fake_seed_peer,
        vec![
            format!("/dns4/loopback.example/tcp/{probe_port}").parse().unwrap(),
            format!("/dns4/loopback.example/tcp/{probe_port}/ws").parse().unwrap(),
        ],
        true,
    );

    // Live-mode node: `CheckedDial` rejects the resolved 127.0.0.1 before any TCP connection is attempted.
    let live_key = grind("0xl", &anchor("0xl"), 0, RULES.position_bits);
    let mut live_cfg = Config::new(Claim { identity: "0xl".into(), index: 0 });
    live_cfg.listen = vec![];
    live_cfg.announce_listen = false;
    live_cfg.probe = Duration::from_secs(3600);
    live_cfg.rules = RULES;
    live_cfg.dns_resolver = Some(dns_cfg.clone());
    let live = Net::start(live_key, live_cfg, reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    register(&reg, "0xl", live.peer_id(), vec![], false);

    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0, "live node must never dial a DNS name resolving to loopback");
    assert!(live.table().await.is_empty(), "live node must not admit a loopback-resolved DNS seed");
    live.vanish().await;
    probe_task.abort();

    // Devnet exception (`announce_listen == true`): dialing the same loopback-resolving DNS name succeeds.
    let dev_reg = Arc::new(Reg::default());
    let seed_key = grind("0xd", &anchor("0xd"), 0, RULES.position_bits);
    let mut seed_cfg = Config::new(Claim { identity: "0xd".into(), index: 0 });
    seed_cfg.listen = vec!["/ip4/127.0.0.1/tcp/0/ws".parse().unwrap()];
    seed_cfg.announce_listen = true;
    seed_cfg.rules = RULES;
    let seed = Net::start(seed_key, seed_cfg, dev_reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    let seed_ws = until(|| async { seed.listening().await.into_iter().next() }).await;
    let seed_port = seed_ws
        .iter()
        .find_map(|p| match p {
            Protocol::Tcp(port) => Some(port),
            _ => None,
        })
        .unwrap();
    register(
        &dev_reg,
        "0xd",
        seed.peer_id(),
        vec![format!("/dns4/loopback.example/tcp/{seed_port}/ws").parse().unwrap()],
        true,
    );

    let dev_key = grind("0xe", &anchor("0xe"), 0, RULES.position_bits);
    let mut dev_cfg = Config::new(Claim { identity: "0xe".into(), index: 0 });
    dev_cfg.listen = vec![];
    dev_cfg.announce_listen = true;
    dev_cfg.rules = RULES;
    dev_cfg.dns_resolver = Some(dns_cfg);
    let dev = Net::start(dev_key, dev_cfg, dev_reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    register(&dev_reg, "0xe", dev.peer_id(), vec![], false);
    until(|| async { dev.table().await.iter().any(|(p, _)| *p == seed.peer_id()).then_some(()) }).await;

    dev.vanish().await;
    seed.vanish().await;
    dns_task.abort();
}

/// Production topology test: relay seed listens ONLY on loopback plain WS (`/ip4/127.0.0.1/tcp/<ws_port>/ws`),
/// announces `/dns4/p2p.example/tcp/<tls_port>/tls/ws` fronted by a TLS-terminating reverse proxy on a non-loopback
/// interface, and relays a NAT'd provider's listings and paid body to a fresh NAT'd seeker with zero direct connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_reverse_proxy_dns_wss_relay_serves_nat_provider_to_fresh_seeker() {
    let Some(ext_ip) = non_loopback_ipv4() else {
        eprintln!("skipped: this machine has no non-loopback IPv4 interface");
        return;
    };

    // Self-signed TLS cert for `p2p.example`, trusted only by the test nodes' WSS client configs.
    let rcgen::CertifiedKey { cert, key_pair } =
        rcgen::generate_simple_self_signed(vec!["p2p.example".to_string()]).unwrap();
    let cert_der = cert.der().to_vec();
    let key_der = key_pair.serialize_der();

    let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(cert_der.clone())],
            rustls::pki_types::PrivateKeyDer::try_from(key_der).unwrap(),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

    // Bind the external TLS proxy port first so the relay node can announce its exact DNS/WSS multiaddr at boot.
    let tls_listener = tokio::net::TcpListener::bind((ext_ip, 0)).await.unwrap();
    let tls_port = tls_listener.local_addr().unwrap().port();
    let announced_wss: Multiaddr = format!("/dns4/p2p.example/tcp/{tls_port}/tls/ws").parse().unwrap();

    let (dns_cfg, dns_task) = start_test_dns(HashMap::from([("p2p.example".into(), ext_ip)])).await;
    let reg = Arc::new(Reg::default());
    let recipe = br#"{"method":"GET","url":"https://example.com/api/wss-proxied"}"#.to_vec();

    // Relay seed: listens ONLY on loopback WS (never on `ext_ip`) and announces `announced_wss`.
    let relay_key = grind("0xr", &anchor("0xr"), 0, RULES.position_bits);
    let mut relay_cfg = Config::new(Claim { identity: "0xr".into(), index: 0 });
    relay_cfg.listen = vec![];
    relay_cfg.required_listen = vec!["/ip4/127.0.0.1/tcp/0/ws".parse().unwrap()];
    relay_cfg.announce = vec![announced_wss.clone()];
    relay_cfg.announce_listen = false;
    relay_cfg.probe = Duration::from_secs(3600);
    relay_cfg.rules = RULES;
    relay_cfg.mcp = McpDoor(Some(Arc::new(EchoMcp("relay"))));
    let relay = Net::start(relay_key, relay_cfg, reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    let relay_loopback_ws = until(|| async { relay.listening().await.into_iter().next() }).await;
    let ws_port = relay_loopback_ws
        .iter()
        .find_map(|p| match p {
            Protocol::Tcp(port) => Some(port),
            _ => None,
        })
        .unwrap();
    assert_eq!(relay.published().await, vec![announced_wss.clone()], "only the public DNS/WSS address is published");

    // TLS-terminating reverse proxy: accepts TLS on `ext_ip:tls_port` and forwards plain WS bytes to `127.0.0.1:ws_port`.
    let proxy_task = tokio::spawn(async move {
        while let Ok((tcp, _)) = tls_listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls_stream) = acceptor.accept(tcp).await {
                    if let Ok(mut backend) = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, ws_port)).await {
                        let _ = tokio::io::copy_bidirectional(&mut tls_stream, &mut backend).await;
                    }
                }
            });
        }
    });

    register(&reg, "0xr", relay.peer_id(), vec![announced_wss.clone()], true);

    // NAT'd provider: no direct listeners, dials relay via DNS/TLS/WSS through the reverse proxy.
    let provider_key = grind("0xa", &anchor("0xa"), 0, RULES.position_bits);
    let mut provider_cfg = Config::new(Claim { identity: "0xa".into(), index: 0 });
    provider_cfg.listen = vec![];
    provider_cfg.announce_listen = false;
    provider_cfg.probe = Duration::from_millis(200);
    provider_cfg.rules = RULES;
    provider_cfg.dns_resolver = Some(dns_cfg.clone());
    provider_cfg.ws_tls_trust_anchors = vec![cert_der.clone()];
    provider_cfg.mcp = McpDoor(Some(Arc::new(EchoMcp("provider"))));
    let provider = Net::start_with_bodies(
        provider_key,
        provider_cfg,
        reg.clone(),
        Arc::new(Own(vec![listing(ENTRY_A, "0xa")])),
        Arc::new(Store(HashMap::from([(BODY.into(), recipe.clone())]))),
    )
    .await
    .unwrap();
    register(&reg, "0xa", provider.peer_id(), vec![], false);

    let relayed = until(|| async {
        provider
            .published()
            .await
            .into_iter()
            .find(|a| a.iter().any(|p| p == Protocol::P2pCircuit))
    })
    .await;
    let expected_circuit = format!("{announced_wss}/p2p/{}/p2p-circuit", relay.peer_id());
    assert_eq!(relayed.to_string(), expected_circuit, "provider must advertise the proxied DNS/WSS relay circuit");
    assert!(
        provider.listening().await.iter().all(|a| a.iter().any(|p| p == Protocol::P2pCircuit)),
        "provider must have no direct listen address"
    );

    provider.provide(SITE).await.unwrap();
    provider.provide_body(BODY).await.unwrap();
    until(|| async { relay.recorded_site_providers(SITE).await.contains(&provider.peer_id()).then_some(()) }).await;
    until(|| async { relay.recorded_body_providers(BODY).await.contains(&provider.peer_id()).then_some(()) }).await;

    // Fresh NAT'd seeker: knows only the relay's DNS/WSS address, discovers provider and fetches body via circuit.
    let seeker_key = grind("0xb", &anchor("0xb"), 0, RULES.position_bits);
    let mut seeker_cfg = Config::new(Claim { identity: "0xb".into(), index: 0 });
    seeker_cfg.listen = vec![];
    seeker_cfg.announce_listen = false;
    seeker_cfg.probe = Duration::from_secs(3600);
    seeker_cfg.rules = RULES;
    seeker_cfg.dns_resolver = Some(dns_cfg.clone());
    seeker_cfg.ws_tls_trust_anchors = vec![cert_der.clone()];
    let seeker = Net::start(seeker_key, seeker_cfg, reg.clone(), Arc::new(Own(vec![]))).await.unwrap();
    register(&reg, "0xb", seeker.peer_id(), vec![], false);
    until(|| async { seeker.table().await.iter().any(|(p, _)| *p == relay.peer_id()).then_some(()) }).await;

    let found = until(|| async { Some(seeker.find(SITE).await.ok()?).filter(|f| !f.listings.is_empty()) }).await;
    assert_eq!(found.sources, ["0xa"]);
    assert_eq!(found.listings.iter().map(|l| l.entry_id.as_str()).collect::<Vec<_>>(), [ENTRY_A]);

    let holders = until(|| async { Some(seeker.find_body_providers(BODY).await.ok()?).filter(|h| !h.is_empty()) }).await;
    assert_eq!(holders, [provider.peer_id()]);
    assert_eq!(seeker.fetch_body(provider.peer_id(), BODY, PAID).await, Ok(recipe));

    // Direct `McpClient` (`unb mcp --peer`) reaches both the relay's published DNS/WSS address and the NAT'd
    // provider's published relayed circuit through the TLS-terminating reverse proxy.
    let mcp = McpClient::start_with(Some(dns_cfg), vec![cert_der]).unwrap();
    let ask = |payload: &[u8]| McpAsk {
        method: "POST".into(),
        target: "/mcp".into(),
        headers: vec![("content-type".into(), "application/json".into())],
        body: payload.to_vec(),
    };
    let relay_ans = mcp.ask(relay.peer_id(), relay.published().await, ask(b"hello-relay")).await.unwrap();
    assert_eq!(relay_ans.status, 200);
    assert_eq!(relay_ans.header("x-node"), Some("relay"));
    assert_eq!(relay_ans.body, b"hello-relay");

    let provider_ans = mcp
        .ask(provider.peer_id(), provider.published().await, ask(b"hello-provider"))
        .await
        .unwrap();
    assert_eq!(provider_ans.status, 200);
    assert_eq!(provider_ans.header("x-node"), Some("provider"));
    assert_eq!(provider_ans.body, b"hello-provider");

    seeker.vanish().await;
    provider.vanish().await;
    relay.vanish().await;
    proxy_task.abort();
    dns_task.abort();
}

/// If a live node configures a WebSocket proxy backend (`required_listen`) whose port is already occupied, startup
/// must fail even when ordinary TCP/QUIC listeners bind — preventing an unreachable WSS relay from being announced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn occupied_required_ws_port_fails_startup_even_when_ordinary_listener_succeeds() {
    let blocker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let occupied_port = blocker.local_addr().unwrap().port();

    let reg = Arc::new(Reg::default());
    let key = grind("0xo", &anchor("0xo"), 0, RULES.position_bits);
    let mut cfg = Config::new(Claim { identity: "0xo".into(), index: 0 });
    cfg.listen = vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()];
    cfg.required_listen = vec![format!("/ip4/127.0.0.1/tcp/{occupied_port}/ws").parse().unwrap()];
    cfg.announce = vec!["/dns4/p2p.example/tcp/443/tls/ws".parse().unwrap()];
    cfg.announce_listen = false;
    cfg.rules = RULES;

    let err = match Net::start(key, cfg, reg, Arc::new(Own(vec![]))).await {
        Ok(net) => {
            net.vanish().await;
            panic!("startup must fail when the required WebSocket port is occupied");
        }
        Err(e) => e,
    };
    assert!(
        err.contains(&occupied_port.to_string()),
        "error should identify the occupied WS listener port {occupied_port}: {err}"
    );
    drop(blocker);
}

/// Even when `required_listen` (e.g. a loopback WS backend) binds cleanly, a nonempty `cfg.listen` whose ordinary
/// listeners all fail must still fail startup instead of silently dropping ordinary TCP/QUIC connectivity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_ordinary_listener_fails_startup_even_when_required_ws_binds() {
    let reg = Arc::new(Reg::default());
    let key = grind("0xu", &anchor("0xu"), 0, RULES.position_bits);
    let mut cfg = Config::new(Claim { identity: "0xu".into(), index: 0 });
    cfg.listen = vec!["/memory/1".parse().unwrap()];
    cfg.required_listen = vec!["/ip4/127.0.0.1/tcp/0/ws".parse().unwrap()];
    cfg.announce = vec!["/dns4/p2p.example/tcp/443/tls/ws".parse().unwrap()];
    cfg.announce_listen = false;
    cfg.rules = RULES;

    let err = match Net::start(key, cfg, reg, Arc::new(Own(vec![]))).await {
        Ok(net) => {
            net.vanish().await;
            panic!("startup must fail when all configured ordinary listeners fail");
        }
        Err(e) => e,
    };
    assert!(err.contains("can't listen on any address"), "unexpected error: {err}");
}
