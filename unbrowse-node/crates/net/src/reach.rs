//! Where a node can be reached from another machine. A node listens on every interface, and the addresses it hears
//! back from the swarm include ones no other machine can use: loopback, the unspecified address it bound, a link-local
//! address that means something only on one link. What it publishes (R1.15), and what it takes from a peer to dial
//! it again, is what is left once those are dropped. Private addresses stay: a LAN or a private network such as a
//! tailnet is exactly where other nodes may reach it.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::future::MapErr;
use futures::TryFutureExt as _;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::transport::{Boxed, DialOpts, ListenerId, TransportError, TransportEvent};
use libp2p::core::upgrade::Version;
use libp2p::core::Transport;
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::{noise, tcp, yamux, Multiaddr, PeerId};

/// The addresses to listen on for a node others dial: every interface, IPv4 and IPv6, TCP and QUIC, on one port.
pub fn listen_all(port: u16) -> Vec<Multiaddr> {
    let on = |ip: IpAddr| -> [Multiaddr; 2] {
        let base = Multiaddr::empty().with(match ip {
            IpAddr::V4(v4) => Protocol::Ip4(v4),
            IpAddr::V6(v6) => Protocol::Ip6(v6),
        });
        [base.clone().with(Protocol::Tcp(port)), base.with(Protocol::Udp(port)).with(Protocol::QuicV1)]
    };
    [on(Ipv4Addr::UNSPECIFIED.into()), on(Ipv6Addr::UNSPECIFIED.into())].into_iter().flatten().collect()
}

/// Whether another machine could dial `addr`. Its first address — the node's own or, for a relayed address, the
/// relay's — must be a reachable IP or a valid non-local DNS name (`/dns`, `/dns4`, `/dns6`).
pub fn dialable(addr: &Multiaddr) -> bool {
    match addr.iter().next() {
        Some(Protocol::Ip4(ip)) => reachable_v4(ip),
        Some(Protocol::Ip6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => reachable_v4(v4),
            None => reachable_v6(ip),
        },
        Some(Protocol::Dns(name) | Protocol::Dns4(name) | Protocol::Dns6(name)) => {
            reachable_dns(name.as_ref())
        }
        _ => false,
    }
}

/// Whether `addr` is globally reachable from the public internet (a valid non-local DNS name or a globally routable
/// IP, rather than a LAN or tailnet private address). Used to prefer public addresses when picking a relay address.
pub(crate) fn is_global(addr: &Multiaddr) -> bool {
    match addr.iter().next() {
        Some(Protocol::Ip4(ip)) => global_v4(ip),
        Some(Protocol::Ip6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => global_v4(v4),
            None => global_v6(ip),
        },
        Some(Protocol::Dns(name) | Protocol::Dns4(name) | Protocol::Dns6(name)) => {
            reachable_dns(name.as_ref())
        }
        _ => false,
    }
}

/// Error returned by [`CheckedDial`] when a resolved destination violates [`dialable`] on a live network, or when the
/// underlying transport fails.
#[derive(Debug)]
pub(crate) enum CheckedDialError<E> {
    Rejected(Multiaddr),
    Inner(E),
}

impl<E: fmt::Display> fmt::Display for CheckedDialError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckedDialError::Rejected(addr) => write!(f, "resolved address is not dialable on a live network: {addr}"),
            CheckedDialError::Inner(e) => fmt::Display::fmt(e, f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for CheckedDialError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CheckedDialError::Rejected(_) => None,
            CheckedDialError::Inner(e) => Some(e),
        }
    }
}

/// Wraps a libp2p [`Transport`] inside DNS resolution so every resolved outbound destination must pass [`dialable`]
/// on live networks (`enforce == true`). Prevents a valid-looking DNS hostname (or TXT expansion) that resolves to
/// loopback, unspecified, or link-local from bypassing the live-network loopback invariant while preserving devnet
/// (`announce_listen == true`) dials and local `listen_on` bindings (such as loopback WS behind a reverse proxy).
#[derive(Debug, Clone)]
pub(crate) struct CheckedDial<T> {
    inner: T,
    enforce: bool,
}

impl<T> CheckedDial<T> {
    pub(crate) fn new(inner: T, enforce: bool) -> Self {
        Self { inner, enforce }
    }
}

impl<T: Transport + Unpin> Transport for CheckedDial<T>
where
    T::Error: 'static,
{
    type Output = T::Output;
    type Error = CheckedDialError<T::Error>;
    type ListenerUpgrade = MapErr<T::ListenerUpgrade, fn(T::Error) -> Self::Error>;
    type Dial = MapErr<T::Dial, fn(T::Error) -> Self::Error>;

    fn listen_on(&mut self, id: ListenerId, addr: Multiaddr) -> Result<(), TransportError<Self::Error>> {
        self.inner.listen_on(id, addr).map_err(|e| e.map(CheckedDialError::Inner))
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.inner.remove_listener(id)
    }

    fn dial(&mut self, addr: Multiaddr, opts: DialOpts) -> Result<Self::Dial, TransportError<Self::Error>> {
        if self.enforce && !dialable(&addr) {
            return Err(TransportError::Other(CheckedDialError::Rejected(addr)));
        }
        self.inner
            .dial(addr, opts)
            .map(|fut| fut.map_err(CheckedDialError::Inner as fn(T::Error) -> Self::Error))
            .map_err(|e| e.map(CheckedDialError::Inner))
    }

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        Pin::new(&mut self.get_mut().inner).poll(cx).map(|event| {
            event
                .map_upgrade(|up| up.map_err(CheckedDialError::Inner as fn(T::Error) -> Self::Error))
                .map_err(CheckedDialError::Inner)
        })
    }
}

fn wrap_ws_transport<T>(
    inner: T,
    key: &Keypair,
    ws_tls_trust_anchors: &[Vec<u8>],
) -> Result<Boxed<(PeerId, StreamMuxerBox)>, String>
where
    T: Transport + Send + Unpin + 'static,
    T::Output: futures::AsyncRead + futures::AsyncWrite + Send + Unpin + 'static,
    T::Error: Send + Sync + 'static,
    T::Dial: Send + 'static,
    T::ListenerUpgrade: Send + 'static,
{
    let mut ws_cfg = libp2p::websocket::Config::new(inner);
    if !ws_tls_trust_anchors.is_empty() {
        let mut tls = libp2p::websocket::tls::Config::builder();
        for der in ws_tls_trust_anchors {
            tls.add_trust(&libp2p::websocket::tls::Certificate::new(der.clone()))
                .map_err(|e| e.to_string())?;
        }
        ws_cfg.set_tls_config(tls.finish());
    }
    Ok(ws_cfg
        .upgrade(Version::V1Lazy)
        .authenticate(noise::Config::new(key).map_err(|e| e.to_string())?)
        .multiplex(yamux::Config::default())
        .map(|(p, c), _| (p, StreamMuxerBox::new(c)))
        .boxed())
}

/// Shared libp2p transport stack for both [`crate::Net`] and [`crate::McpClient`]: TCP + QUIC wrapped in DNS, plus
/// WebSocket (WS and TLS/WSS) wrapping DNS+TCP so TLS verifies hostnames before resolution. Outbound dials pass
/// through [`CheckedDial`] after DNS resolution when `enforce_dialable` is true. If system DNS initialization fails
/// (for example on a host without `/etc/resolv.conf`), DNS unavailability is reported and literal-IP TCP/QUIC/WS
/// transports stay usable.
pub(crate) fn build_transport(
    key: &Keypair,
    enforce_dialable: bool,
    dns_resolver: Option<(libp2p::dns::ResolverConfig, libp2p::dns::ResolverOpts)>,
    ws_tls_trust_anchors: &[Vec<u8>],
) -> Result<Boxed<(PeerId, StreamMuxerBox)>, String> {
    build_transport_with_dns_fallback(key, enforce_dialable, dns_resolver, ws_tls_trust_anchors, true)
}

fn build_transport_with_dns_fallback(
    key: &Keypair,
    enforce_dialable: bool,
    dns_resolver: Option<(libp2p::dns::ResolverConfig, libp2p::dns::ResolverOpts)>,
    ws_tls_trust_anchors: &[Vec<u8>],
    try_system_dns: bool,
) -> Result<Boxed<(PeerId, StreamMuxerBox)>, String> {
    let tcp_t = CheckedDial::new(tcp::tokio::Transport::new(tcp::Config::default()), enforce_dialable)
        .upgrade(Version::V1Lazy)
        .authenticate(noise::Config::new(key).map_err(|e| e.to_string())?)
        .multiplex(yamux::Config::default())
        .map(|(p, c), _| (p, StreamMuxerBox::new(c)));
    let quic_t = CheckedDial::new(
        libp2p::quic::tokio::Transport::new(libp2p::quic::Config::new(key)),
        enforce_dialable,
    )
    .map(|(p, c), _| (p, StreamMuxerBox::new(c)));
    let ip_t = tcp_t.or_transport(quic_t).map(|either, _| either.into_inner());
    let ws_tcp = CheckedDial::new(tcp::tokio::Transport::new(tcp::Config::default()), enforce_dialable);

    let (dns_ip_t, ws_t) = match dns_resolver {
        Some((rcfg, ropts)) => (
            libp2p::dns::tokio::Transport::custom(ip_t, rcfg.clone(), ropts.clone()).boxed(),
            wrap_ws_transport(libp2p::dns::tokio::Transport::custom(ws_tcp, rcfg, ropts), key, ws_tls_trust_anchors)?,
        ),
        None => {
            let sys_ip = if try_system_dns {
                libp2p::dns::tokio::Transport::system(ip_t)
            } else {
                Err(std::io::Error::new(std::io::ErrorKind::NotFound, "simulated missing system DNS config"))
            };
            match sys_ip {
                Ok(dns_ip) => match libp2p::dns::tokio::Transport::system(ws_tcp) {
                    Ok(dns_ws) => (dns_ip.boxed(), wrap_ws_transport(dns_ws, key, ws_tls_trust_anchors)?),
                    Err(e) => {
                        eprintln!("net: system DNS resolver unavailable for WebSocket ({e}); continuing with literal-IP WebSocket transport");
                        let fallback_ws_tcp = CheckedDial::new(tcp::tokio::Transport::new(tcp::Config::default()), enforce_dialable);
                        (dns_ip.boxed(), wrap_ws_transport(fallback_ws_tcp, key, ws_tls_trust_anchors)?)
                    }
                },
                Err(e) => {
                    eprintln!("net: system DNS resolver unavailable ({e}); continuing with literal-IP TCP/QUIC/WS transports only");
                    let fallback_tcp = CheckedDial::new(tcp::tokio::Transport::new(tcp::Config::default()), enforce_dialable)
                        .upgrade(Version::V1Lazy)
                        .authenticate(noise::Config::new(key).map_err(|e| e.to_string())?)
                        .multiplex(yamux::Config::default())
                        .map(|(p, c), _| (p, StreamMuxerBox::new(c)));
                    let fallback_quic = CheckedDial::new(
                        libp2p::quic::tokio::Transport::new(libp2p::quic::Config::new(key)),
                        enforce_dialable,
                    )
                    .map(|(p, c), _| (p, StreamMuxerBox::new(c)));
                    let fallback_ip = fallback_tcp.or_transport(fallback_quic).map(|either, _| either.into_inner()).boxed();
                    (fallback_ip, wrap_ws_transport(ws_tcp, key, ws_tls_trust_anchors)?)
                }
            }
        }
    };

    Ok(ws_t.or_transport(dns_ip_t).map(|either, _| either.into_inner()).boxed())
}

fn reachable_v4(ip: Ipv4Addr) -> bool {
    // Link-local (169.254/16) is self-assigned when nothing else is, and means a different host on every link.
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local())
}

fn reachable_v6(ip: Ipv6Addr) -> bool {
    // A link-local address (fe80::/10) needs the interface it is on to be dialled, and a multiaddr can't carry that.
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_unicast_link_local())
}

fn global_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let cgnat = o[0] == 100 && (o[1] & 0b1100_0000) == 64; // 100.64.0.0/10 (RFC 6598 / tailnets)
    let this_net = o[0] == 0; // 0.0.0.0/8
    let reserved = o[0] >= 240; // 240.0.0.0/4
    reachable_v4(ip) && !ip.is_private() && !cgnat && !this_net && !reserved
}

fn global_v6(ip: Ipv6Addr) -> bool {
    let ula = (ip.segments()[0] & 0xfe00) == 0xfc00; // fc00::/7 (unique local)
    reachable_v6(ip) && !ula
}

fn reachable_dns(host: &str) -> bool {
    if host.is_empty() || host.contains(char::is_whitespace) {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => global_v4(v4),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => global_v4(v4),
                None => global_v6(v6),
            },
        };
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "local"
        || lower.ends_with(".local")
        || lower == "internal"
        || lower.ends_with(".internal")
        || lower == "localdomain"
        || lower.ends_with(".localdomain")
        || lower == "home.arpa"
        || lower.ends_with(".home.arpa")
    {
        return false;
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let valid_label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !labels.iter().all(|l| valid_label(l)) {
        return false;
    }
    let tld = labels.last().expect("labels.len() >= 2");
    tld.len() >= 2 && !tld.bytes().all(|b| b.is_ascii_digit())
}

/// What a node publishes: the addresses its owner names first, in the owner's order, then those other nodes have
/// confirmed (AutoNAT, a relay's reservation), then its interface addresses; each only if another machine could dial
/// it, once, without a trailing `/p2p/<peer>` (the reader adds the peer ID it already knows). The swarm hands out the
/// last two in no fixed order, so each is sorted: the same addresses publish the same bytes, and cost no write.
pub fn published(announced: &[Multiaddr], confirmed: &[Multiaddr], listening: &[Multiaddr]) -> Vec<Multiaddr> {
    let bare = |a: &Multiaddr| {
        let mut a = a.clone();
        if matches!(a.iter().last(), Some(Protocol::P2p(_))) {
            a.pop();
        }
        a
    };
    let sorted = |xs: &[Multiaddr]| {
        let mut xs: Vec<Multiaddr> = xs.iter().map(bare).collect();
        xs.sort_by_key(|a| a.to_string());
        xs
    };
    let mut out: Vec<Multiaddr> = Vec::new();
    for a in announced.iter().map(bare).chain(sorted(confirmed)).chain(sorted(listening)) {
        if dialable(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addrs(xs: &[&str]) -> Vec<Multiaddr> {
        xs.iter().map(|x| x.parse().unwrap()).collect()
    }

    #[test]
    fn only_addresses_another_machine_could_dial_are_published() {
        let listening = addrs(&[
            "/ip4/127.0.0.1/tcp/4001",
            "/ip4/0.0.0.0/tcp/4001",
            "/ip6/::1/udp/4001/quic-v1",
            "/ip6/::/tcp/4001",
            "/ip4/169.254.10.2/tcp/4001",
            "/ip6/fe80::1/tcp/4001",
            "/ip4/224.0.0.1/tcp/4001",
            "/ip6/::ffff:127.0.0.1/tcp/4001",
            // A LAN, a carrier-grade NAT or tailnet range, and a global IPv6 address all reach other machines.
            "/ip4/192.168.1.20/tcp/4001",
            "/ip4/100.101.102.103/udp/4001/quic-v1",
            "/ip6/2001:db8::7/tcp/4001",
        ]);
        assert_eq!(
            published(&[], &[], &listening),
            addrs(&["/ip4/100.101.102.103/udp/4001/quic-v1", "/ip4/192.168.1.20/tcp/4001", "/ip6/2001:db8::7/tcp/4001"])
        );
        let mut shuffled = listening.clone();
        shuffled.reverse();
        assert_eq!(published(&[], &[], &shuffled), published(&[], &[], &listening), "the same addresses in any order publish alike");
    }

    #[test]
    fn named_and_confirmed_addresses_come_first_once_each() {
        let (me, relay) = (libp2p::PeerId::random(), libp2p::PeerId::random());
        let announced = addrs(&["/ip4/203.0.113.9/tcp/4001", "/ip4/127.0.0.1/tcp/4001"]);
        let confirmed = addrs(&[
            "/ip4/192.168.1.20/tcp/4001",
            &format!("/ip4/198.51.100.4/tcp/4001/p2p/{relay}/p2p-circuit/p2p/{me}"),
            &format!("/ip4/127.0.0.1/tcp/4001/p2p/{relay}/p2p-circuit/p2p/{me}"),
        ]);
        let listening = addrs(&["/ip4/192.168.1.20/tcp/4001", "/ip4/127.0.0.1/tcp/4001"]);
        assert_eq!(
            published(&announced, &confirmed, &listening),
            addrs(&[
                // An owner can't make the node publish loopback either.
                "/ip4/203.0.113.9/tcp/4001",
                "/ip4/192.168.1.20/tcp/4001",
                // A relayed address counts by the relay's IP, and drops the node's own peer ID.
                &format!("/ip4/198.51.100.4/tcp/4001/p2p/{relay}/p2p-circuit"),
            ])
        );
    }

    #[test]
    fn public_dns_names_are_dialable_while_local_or_invalid_names_are_not() {
        let relay = libp2p::PeerId::random();
        let me = libp2p::PeerId::random();
        for good in [
            "/dns/seed.example.com/tcp/443/tls/ws",
            "/dns4/seed.example.com/tcp/443/tls/ws",
            "/dns4/node.example/tcp/4001",
            "/dns4/seed.example.com./tcp/443/tls/ws",
            "/dns6/v6.example.com/tcp/443/tls/ws",
            "/dns4/203.0.113.9/tcp/443/tls/ws",
            &format!("/dns4/seed.example.com/tcp/443/tls/ws/p2p/{relay}/p2p-circuit"),
        ] {
            let addr: Multiaddr = good.parse().unwrap();
            assert!(dialable(&addr), "should be dialable: {good}");
            assert!(is_global(&addr), "should be global: {good}");
        }
        for bad in [
            "/dnsaddr/bootstrap.example.com",
            "/dns4/localhost/tcp/443/tls/ws",
            "/dns4/LOCALHOST/tcp/443/tls/ws",
            "/dns4/sub.localhost/tcp/443/tls/ws",
            "/dns4/sub.localhost./tcp/443/tls/ws",
            "/dns4/printer.local/tcp/443/tls/ws",
            "/dns4/seed.corp.internal/tcp/443/tls/ws",
            "/dns4/host.localdomain/tcp/443/tls/ws",
            "/dns4/router.home.arpa/tcp/443/tls/ws",
            "/dns4/singlelabel/tcp/443/tls/ws",
            "/dns4/-bad.example.com/tcp/443/tls/ws",
            "/dns4/bad-.example.com/tcp/443/tls/ws",
            "/dns4/a..b.example.com/tcp/443/tls/ws",
            "/dns4/bad_host.example.com/tcp/443/tls/ws",
            "/dns4/127.0.0.1/tcp/443/tls/ws",
            "/dns4/10.0.0.1/tcp/443/tls/ws",
            "/dns4/192.168.1.5/tcp/443/tls/ws",
            "/dns4/100.64.0.1/tcp/443/tls/ws",
            "/dns4/169.254.1.1/tcp/443/tls/ws",
            "/dns6/::1/tcp/443/tls/ws",
            "/dns6/fe80::1/tcp/443/tls/ws",
            "/dns6/fc00::1/tcp/443/tls/ws",
            "/dns4/1.2.3.400/tcp/443/tls/ws",
        ] {
            let addr: Multiaddr = bad.parse().unwrap();
            assert!(!dialable(&addr), "should not be dialable: {bad}");
        }
        assert!(!dialable(&Multiaddr::empty()));
        assert!(!dialable(&Multiaddr::empty().with(Protocol::Dns4("".into()))));
        assert!(!dialable(&Multiaddr::empty().with(Protocol::Dns4(".".into()))));

        // Published keeps valid DNS/WSS and relayed DNS/WSS circuits while dropping loopback WS and local DNS names.
        let announced = addrs(&[
            "/dns4/seed.example.com/tcp/443/tls/ws",
            "/dns4/localhost/tcp/443/tls/ws",
            "/dns4/box.local/tcp/443/tls/ws",
        ]);
        let confirmed = addrs(&[
            &format!("/dns4/seed.example.com/tcp/443/tls/ws/p2p/{relay}/p2p-circuit/p2p/{me}"),
            &format!("/dns4/seed.internal/tcp/443/tls/ws/p2p/{relay}/p2p-circuit/p2p/{me}"),
        ]);
        let listening = addrs(&["/ip4/127.0.0.1/tcp/4002/ws", "/ip6/::1/tcp/4002/ws"]);
        assert_eq!(
            published(&announced, &confirmed, &listening),
            addrs(&[
                "/dns4/seed.example.com/tcp/443/tls/ws",
                &format!("/dns4/seed.example.com/tcp/443/tls/ws/p2p/{relay}/p2p-circuit"),
            ])
        );
    }

    #[test]
    fn a_node_listens_on_every_interface_on_one_port() {
        assert_eq!(
            listen_all(4001),
            addrs(&["/ip4/0.0.0.0/tcp/4001", "/ip4/0.0.0.0/udp/4001/quic-v1", "/ip6/::/tcp/4001", "/ip6/::/udp/4001/quic-v1"])
        );
    }

    /// When system DNS resolver initialization fails, literal-IP TCP and WebSocket connections must still work
    /// (preserving devnet and IP-only peers on systems without a readable resolver config).
    #[tokio::test]
    async fn dns_init_failure_preserves_literal_ip_connectivity() {
        use futures::StreamExt as _;
        use libp2p::swarm::SwarmEvent;

        let make_swarm = || {
            let key = Keypair::generate_ed25519();
            let transport = build_transport_with_dns_fallback(&key, false, None, &[], false).unwrap();
            let Ok(builder) = libp2p::SwarmBuilder::with_existing_identity(key)
                .with_tokio()
                .with_other_transport(move |_| transport);
            let Ok(builder) = builder.with_behaviour(|_| libp2p::ping::Behaviour::new(libp2p::ping::Config::new()));
            builder.build()
        };

        let mut server = make_swarm();
        let server_id = *server.local_peer_id();
        server.listen_on("/ip4/127.0.0.1/tcp/0".parse().unwrap()).unwrap();
        server.listen_on("/ip4/127.0.0.1/tcp/0/ws".parse().unwrap()).unwrap();

        let mut listen_addrs = Vec::new();
        while listen_addrs.len() < 2 {
            if let SwarmEvent::NewListenAddr { address, .. } = server.select_next_some().await {
                listen_addrs.push(address);
            }
        }
        assert!(listen_addrs.iter().any(|a| a.iter().any(|p| matches!(p, Protocol::Ws(_)))));
        assert!(listen_addrs.iter().any(|a| !a.iter().any(|p| matches!(p, Protocol::Ws(_)))));

        let ws_addr = listen_addrs
            .iter()
            .find(|a| a.iter().any(|p| matches!(p, Protocol::Ws(_))))
            .expect("WS listener")
            .clone();
        let tcp_addr = listen_addrs
            .iter()
            .find(|a| !a.iter().any(|p| matches!(p, Protocol::Ws(_))))
            .expect("plain TCP listener")
            .clone();

        // Verify plain TCP and WebSocket each connect independently over literal IP with DNS unavailable.
        for (label, target, expect_ws) in [("plain TCP", tcp_addr, false), ("WebSocket", ws_addr, true)] {
            let mut client = make_swarm();
            client.dial(target).unwrap();
            let connected = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    tokio::select! {
                        ev = client.select_next_some() => {
                            if let SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } = ev {
                                if peer_id == server_id {
                                    let is_ws = endpoint.get_remote_address().iter().any(|p| matches!(p, Protocol::Ws(_)));
                                    assert_eq!(is_ws, expect_ws, "{label}: unexpected endpoint transport {}", endpoint.get_remote_address());
                                    return true;
                                }
                            }
                        }
                        _ = server.select_next_some() => {}
                    }
                }
            })
            .await;
            assert_eq!(connected, Ok(true), "{label}: literal-IP connection must succeed when system DNS init fails");
        }
    }
}
