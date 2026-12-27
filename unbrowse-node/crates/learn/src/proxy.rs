//! The resolver the node's own browser uses: a SOCKS5 proxy that resolves every name itself, checks the answer
//! against the node's egress rule, and only then opens the connection.
//!
//! Chrome connects to it and hands it a hostname; this resolves that name through [`crate::egress`], which refuses a
//! public name that answers with an address inside the owner's network, and pins the address it checked. So a page the
//! browser loads can no longer resolve a public name to the owner's loopback, intranet or the cloud metadata address:
//! that was the gap `SECURITY.md` recorded — "pages the node's browser loads resolve in the browser".
//!
//! Why a proxy and not the engine's fetch interception: interception answers each request from Rust, so the site is
//! handed Rust's TLS handshake instead of the browser's, and the handshake is exactly what the door reads. A SOCKS5
//! tunnel carries the browser's own bytes untouched — Chrome's ClientHello and HTTP/2 settings arrive as they are —
//! while the name is resolved here. The tunnel is opaque: nothing is learned from the traffic and nothing rewritten.
//!
//! Two rules, one per kind of client, each on a listener of its own so a connection can't claim the other's:
//!
//! - **The browser** ([`switches`]): a page the node's browser loads never reaches this machine, nor a link-local
//!   address (where a cloud's metadata service answers), whatever led the browser there: an address typed, a redirect, a
//!   script's navigation, a name rebound between two lookups. The check is on the address the socket connects to,
//!   resolved here, so there is no second lookup for the answer to change between. An address inside the owner's
//!   network (a private or unique-local range) is reached only when the owner has turned on Reach private networks. The
//!   node's own control channels are never reached through the browser, so the rule carries no exception for them.
//! - **The node's pinned calls** ([`local_url`]): the node's own rule (`Egress::Own`): a public name must resolve to a
//!   public address, and a place addressed plainly goes where it says, as the call's own transport would decide.
//!
//! A browser is never launched outside the rule: [`switches`] is the one place a launch gets its proxy, it starts the
//! proxy when it isn't up (a few tries), and when it still can't, it says so and the launch is refused. A start that
//! failed is not remembered: the next launch tries again.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How long the proxy waits for a client that connected and says nothing, and for a target to accept.
const HELLO: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(10);
/// How long a tunnel stays open after one side finishes sending (EOF) so the peer can drain its final reply
/// before both sockets are closed. Without a bound, a server that closes its write half while the browser holds
/// its side open leaves both descriptors stuck in FIN_WAIT_2 / CLOSE_WAIT until the node runs out of files.
const HALF_CLOSE: Duration = Duration::from_secs(5);
/// How long a tunnel with zero bytes moving in either direction stays open before being reaped so silent
/// keep-alive sockets cannot accumulate indefinitely.
const TUNNEL_IDLE: Duration = Duration::from_secs(300);

/// How many times a launch tries to start a proxy that isn't up before it is refused.
const START_TRIES: u32 = 3;

/// Whose connections a listener carries, and so which rule they meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Carries {
    /// The node's browser: never this machine or a link-local address; inside the network only with the owner's setting.
    Browser,
    /// The node's own pinned calls: the node's own rule.
    Calls,
}

/// A site browser's dedicated proxy listener and the channel that stops both its accept loop and every active
/// tunnel carried on it when that browser closes (`release`).
struct LabelledListener {
    port: u16,
    stop: tokio::sync::watch::Sender<bool>,
}

/// One shared async runtime for every proxy listener so opening browsers for many sites never leaks a thread,
/// kqueue, or eventfd pair per site.
static RUNTIME: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
/// Each listener's port for this process, once it is up. Only a start that worked is kept.
static BROWSER: Mutex<Option<u16>> = Mutex::new(None);
/// A site's own browser's listener, by the site: a connection on it is that browser's, so the checkout hold can tell
/// the checkout's own browser from every other (`hold::browser_refused`).
static LABELLED: Mutex<BTreeMap<String, LabelledListener>> = Mutex::new(BTreeMap::new());
static CALLS: Mutex<Option<u16>> = Mutex::new(None);

/// Which sites leave through which upstream: a registrable site (or `*`) to a `socks5://user:pass@host:port`. A site
/// with one sends its browser and its browserless calls through the same public address, so the client that earned a
/// credential and the calls that spend it are the same client to the site. Empty: direct, as before.
static PINS: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());

/// Sets the pins from the owner's settings: keys lowercased, blank entries dropped. A site's own entry wins over `*`.
pub fn pin_all(pins: BTreeMap<String, String>) {
    let mut held = PINS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    *held = pins
        .into_iter()
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();
}

/// Pins one site's upstream for the running node, as the owner's settings do, without touching the rest: the gateway
/// hands a node with no exit of its own one, and every walk to that site then leaves through it (`gateway::exit_url`).
pub fn pin(host: &str, upstream: &str) {
    let host = host.trim().to_ascii_lowercase();
    let upstream = upstream.trim();
    if host.is_empty() || upstream.is_empty() {
        return;
    }
    let mut held = PINS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    held.insert(host, upstream.to_string());
}

/// The upstream `host` leaves through, if one is pinned: its own site's, else `*`.
pub fn pinned(host: &str) -> Option<String> {
    let held = PINS.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let site = crate::identity::site_of(host);
    held.get(&host.to_ascii_lowercase())
        .or_else(|| held.get(&site.to_ascii_lowercase()))
        .or_else(|| held.get("*"))
        .cloned()
}

/// The calls' proxy address, when it is up: a client whose site is pinned goes through it, so the pin applies to the
/// browserless side exactly as it does to the browser's.
pub fn local_url() -> Option<String> {
    let port = up(&CALLS, || start(Carries::Calls, None)).ok()?;
    Some(format!("socks5h://127.0.0.1:{port}"))
}

/// The switches every browser the node launches runs with, so that every connection it makes meets the browser's
/// rule: `--proxy-server`; the bypass list that keeps Chrome from taking loopback around it (`<-loopback>` *removes*
/// Chrome's implicit loopback bypass); `--disable-quic`, so Chrome can't reach an origin over UDP QUIC (which a TCP
/// proxy can't carry) and skip the check; and WebRTC held to the proxy, so a page can't open UDP to an address the
/// proxy never sees. This is the one place a launch gets them.
///
/// An error when the proxy isn't up after [`START_TRIES`] tries: the launch is refused rather than run outside the rule.
pub fn switches() -> Result<Vec<String>, String> {
    switches_from(up(&BROWSER, || start(Carries::Browser, None))?)
}

/// [`switches`], for `label`'s own browser (a site's): the same rule, on a listener of its own, so the connections it
/// carries are known to be that browser's.
pub fn switches_for(label: &str) -> Result<Vec<String>, String> {
    let mut all = LABELLED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = all.get(label) {
        return switches_from(entry.port);
    }
    let held = Mutex::new(None);
    let named: std::sync::Arc<str> = std::sync::Arc::from(label);
    let mut stop_tx = None;
    let port = up(&held, || {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let port = start_stoppable(Carries::Browser, Some(named.clone()), Some(rx))?;
        stop_tx = Some(tx);
        Some(port)
    })?;
    let stop = stop_tx.expect("a started listener created its stop channel");
    all.insert(label.to_string(), LabelledListener { port, stop });
    switches_from(port)
}

/// Stops the site browser listener for `label`, closing its listening socket and cancelling every active tunnel
/// carried on it. Safe to call when no listener is running for `label`.
pub fn release(label: &str) {
    let mut all = LABELLED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = all.remove(label) {
        let _ = entry.stop.send(true);
    }
}

fn switches_from(port: u16) -> Result<Vec<String>, String> {
    Ok(vec![
        format!("--proxy-server=socks5://127.0.0.1:{port}"),
        "--proxy-bypass-list=<-loopback>".to_string(),
        "--disable-quic".to_string(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
    ])
}

/// The port `held` names, starting it with `start` when it isn't up: a few tries, a short wait between them. A start
/// that failed leaves nothing behind, so the next ask tries again.
fn up(held: &Mutex<Option<u16>>, mut start: impl FnMut() -> Option<u16>) -> Result<u16, String> {
    let mut held = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(port) = *held {
        return Ok(port);
    }
    for attempt in 0..START_TRIES {
        if let Some(port) = start() {
            *held = Some(port);
            return Ok(port);
        }
        if attempt + 1 < START_TRIES {
            std::thread::sleep(Duration::from_millis(200 * u64::from(attempt + 1)));
        }
    }
    Err(format!(
        "the browser's egress proxy didn't start after {START_TRIES} tries, so the browser isn't launched: \
         a browser outside it could reach this machine and the owner's network"
    ))
}

/// Returns the shared proxy runtime handle, creating its single thread on first use. A failure is not remembered so
/// a later launch can retry.
fn proxy_runtime() -> Option<tokio::runtime::Handle> {
    let mut held = RUNTIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(handle) = held.as_ref() {
        return Some(handle.clone());
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    let handle = rt.handle().clone();
    std::thread::Builder::new()
        .name("unbrowse-browser-proxy".into())
        .spawn(move || {
            rt.block_on(std::future::pending::<()>());
        })
        .ok()?;
    *held = Some(handle.clone());
    Some(handle)
}

/// Resolves once `stop` is signalled (`true`) or its sender has been dropped.
async fn stop_signalled(stop: &mut tokio::sync::watch::Receiver<bool>) {
    if *stop.borrow() {
        return;
    }
    while stop.changed().await.is_ok() {
        if *stop.borrow() {
            return;
        }
    }
}

/// Starts a proxy carrying `carries` on the shared proxy runtime: `None` when it couldn't bind or couldn't run.
/// Everything that can fail is done before the port is handed back, so a port handed back is one that answers.
fn start(carries: Carries, label: Option<std::sync::Arc<str>>) -> Option<u16> {
    start_stoppable(carries, label, None)
}

/// Starts a proxy listener on the shared runtime; when `stop` is signalled, the accept loop exits (dropping the
/// listener socket) and every active tunnel spawned from it is cancelled immediately.
fn start_stoppable(carries: Carries, label: Option<std::sync::Arc<str>>, mut stop: Option<tokio::sync::watch::Receiver<bool>>) -> Option<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    listener.set_nonblocking(true).ok()?;
    let handle = proxy_runtime()?;
    let listener = {
        let _in = handle.enter();
        TcpListener::from_std(listener).ok()?
    };
    handle.spawn(async move {
        loop {
            let accepted = match stop.as_mut() {
                Some(rx) => tokio::select! {
                    biased;
                    _ = stop_signalled(rx) => break,
                    res = listener.accept() => res,
                },
                None => listener.accept().await,
            };
            let client = match accepted {
                Ok((client, _)) => client,
                Err(_) => {
                    // Back off on accept errors (e.g. EMFILE/ENFILE) instead of zero-sleep spinning a CPU core at 100%.
                    match stop.as_mut() {
                        Some(rx) => tokio::select! {
                            biased;
                            _ = stop_signalled(rx) => break,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => continue,
                        },
                        None => {
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            continue;
                        }
                    }
                }
            };
            tokio::spawn(serve(client, carries, label.clone(), stop.clone()));
        }
        drop(listener);
    });
    Some(port)
}

/// Whether a connection from the node's browser may go to `ip`. The rule is a property of the address, never a list of
/// hosts:
///
/// - **Never this machine**, whatever the owner's setting: loopback, unspecified, "this network" (`0.0.0.0/8`), and any
///   address one of this machine's own interfaces holds (its LAN, VPN or public address reaches every service bound to
///   all interfaces just as loopback does).
/// - **Never link-local** (`169.254.0.0/16`, `fe80::/10`), whatever the setting: an address that is only meaningful on the
///   wire next to the machine is where a host's own services answer. Every IPv4 instance-metadata service the clouds run
///   sits there (`169.254.169.254` and its neighbours), so they fall under the property, not under a name.
/// - **Inside the owner's network only with Reach private networks on**: private, unique-local, shared (CGNAT) and every
///   other range that isn't public.
/// - Anywhere public.
///
/// An IPv6 address that carries an IPv4 one (mapped, compatible, NAT64, 6to4, Teredo) is judged as that IPv4 address, so
/// a wrapping can't move an address from one class to another.
///
/// What address alone can't tell: an instance-metadata service a cloud puts on a unique-local IPv6 address (or on
/// shared space) looks exactly like the owner's own intranet, so it is refused while Reach private networks is off and
/// reachable while it is on.
pub fn browser_may_reach(ip: IpAddr) -> Result<(), String> {
    let ip = carried(ip);
    if is_this_machine(ip) {
        return Err(format!("{ip} is this machine: a page the node's browser loads never reaches this machine's own services"));
    }
    let link_local = match ip {
        IpAddr::V4(a) => a.is_link_local(),
        IpAddr::V6(a) => (a.segments()[0] & 0xffc0) == 0xfe80,
    };
    if link_local {
        return Err(format!(
            "{ip} is link-local, where a machine's metadata and configuration services answer: the node's browser never goes there"
        ));
    }
    if !crate::egress::is_public_ip(ip) && !crate::egress::private_allowed() {
        return Err(format!(
            "{ip} is inside this network: the node's browser goes there only with Reach private networks on in Settings"
        ));
    }
    Ok(())
}

/// The IPv4 address an IPv6 address carries, or the address itself when it carries none: one rule for every caller
/// ([`agent_browser_core::intercept::embedded_ipv4`]), so a wrapping can't move an address from one class to another.
fn carried(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => agent_browser_core::intercept::embedded_ipv4(v6).map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// Whether `ip` is this machine: loopback, unspecified, "this network", or an address one of its interfaces holds.
fn is_this_machine(ip: IpAddr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || matches!(ip, IpAddr::V4(a) if a.octets()[0] == 0)
        || if_addrs::get_if_addrs().map(|all| all.iter().any(|i| i.ip() == ip)).unwrap_or(false)
}

/// One client: runs [`serve_inner`] and drops both sockets immediately if its site listener is released.
async fn serve(client: TcpStream, carries: Carries, label: Option<std::sync::Arc<str>>, stop: Option<tokio::sync::watch::Receiver<bool>>) {
    match stop {
        Some(mut rx) => {
            tokio::select! {
                biased;
                _ = stop_signalled(&mut rx) => {}
                _ = serve_inner(client, carries, label) => {}
            }
        }
        None => serve_inner(client, carries, label).await,
    }
}

/// One client: greet, take its CONNECT, resolve and check the name, open the target, and tunnel.
async fn serve_inner(mut client: TcpStream, carries: Carries, label: Option<std::sync::Arc<str>>) {
    let Some((host, port)) = tokio::time::timeout(HELLO, handshake(&mut client)).await.ok().flatten() else { return };
    // While a card checkout waits for the owner, a browser connects only as the hold lets it (`hold`). The connection
    // listens for a change in the hold before its first check, so a hold that begins while it resolves or connects is
    // heard; it is checked before the name is resolved, again under the commit lock just before success is replied,
    // and again before the first byte is carried (`carry_while_allowed`).
    let changes = (carries == Carries::Browser).then(crate::hold::watch);
    if carries == Carries::Browser {
        if let Err(why) = crate::hold::browser_authorized(label.as_deref(), &host) {
            eprintln!("browser proxy: {host}: {why}");
            let _ = reply(&mut client, false).await;
            return;
        }
    }
    #[cfg(test)]
    if let Some(addr) = tests::target_for(&host) {
        return serve_to(client, carries, label, host, changes, TcpStream::connect(addr).await.ok()).await;
    }
    let Some(addrs) = resolve(&host, port, carries).await else {
        // Say so, so the client stops waiting. The rule's own words go to the node's log, never to the page.
        let _ = reply(&mut client, false).await;
        return;
    };
    // A pinned site leaves through its upstream: the address is the one resolved and checked here, while the public
    // address the site sees is the upstream's.
    let target = match pinned(&host) {
        Some(upstream) => match tokio::time::timeout(CONNECT, chain(&upstream, &addrs)).await.ok().flatten() {
            Some(t) => Some(t),
            None => {
                eprintln!("browser proxy: {host}: the pinned upstream {} did not carry it", named(&upstream));
                let _ = reply(&mut client, false).await;
                return;
            }
        },
        None => {
            let mut direct = None;
            for addr in addrs {
                if let Ok(Ok(t)) = tokio::time::timeout(CONNECT, TcpStream::connect(addr)).await {
                    direct = Some(t);
                    break;
                }
            }
            direct
        }
    };
    serve_to(client, carries, label, host, changes, target).await;
}

/// The end of [`serve`], once the target is connected (or not): the final authorisation, the reply, and the carrying.
async fn serve_to(mut client: TcpStream, carries: Carries, label: Option<std::sync::Arc<str>>, host: String, changes: Option<tokio::sync::watch::Receiver<u64>>, target: Option<TcpStream>) {
    let Some(target) = target else {
        let _ = reply(&mut client, false).await;
        return;
    };
    #[cfg(test)]
    tests::pause(&host, "connected").await;
    // The final authorisation, under the commit lock, immediately before success is said: a hold made durable while
    // this connection resolved or connected is seen here, and the client hears a refusal. Its generation is what each
    // carried write is held to (`forward`).
    let mut seen = 0;
    if carries == Carries::Browser {
        match crate::hold::browser_authorized(label.as_deref(), &host) {
            Ok(generation) => seen = generation,
            Err(why) => {
                eprintln!("browser proxy: {host}: {why}");
                let _ = reply(&mut client, false).await;
                return;
            }
        }
    }
    if reply(&mut client, true).await.is_err() {
        return;
    }
    #[cfg(test)]
    tests::pause(&host, "replied").await;
    match changes {
        Some(changes) => carry_while_allowed(client, target, label, host, changes, seen).await,
        None => carry_plain(client, target).await,
    }
}

/// Lock-free last-activity timestamp for a tunnel so idle reaping resets whenever bytes move in either direction.
struct Activity {
    origin: tokio::time::Instant,
    last_us: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Self { origin: tokio::time::Instant::now(), last_us: AtomicU64::new(0) }
    }

    fn touch(&self) {
        let us = self.origin.elapsed().as_micros().min(u64::MAX as u128) as u64;
        self.last_us.store(us, Ordering::Relaxed);
    }

    fn deadline(&self, limit: Duration) -> tokio::time::Instant {
        self.origin + Duration::from_micros(self.last_us.load(Ordering::Relaxed)) + limit
    }
}

/// Copies bytes from `from` to `to`, refreshing `activity` on each chunk and shutting down `to` on clean EOF.
async fn copy_stream<R, W>(from: &mut R, to: &mut W, activity: &Activity) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            let _ = to.shutdown().await;
            return Ok(());
        }
        activity.touch();
        to.write_all(&buf[..n]).await?;
        activity.touch();
    }
}

/// Carries a pinned-call tunnel (`Carries::Calls`) with bounded half-close and idle reaping so silent or broken
/// connections cannot hold descriptors indefinitely.
async fn carry_plain<A, B>(client: A, target: B)
where
    A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    carry_plain_with(client, target, HALF_CLOSE, TUNNEL_IDLE).await;
}

async fn carry_plain_with<A, B>(client: A, target: B, half_close: Duration, idle_limit: Duration)
where
    A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut client_rd, mut client_wr) = tokio::io::split(client);
    let (mut target_rd, mut target_wr) = tokio::io::split(target);
    let activity = Activity::new();
    let up = copy_stream(&mut client_rd, &mut target_wr, &activity);
    let down = copy_stream(&mut target_rd, &mut client_wr, &activity);
    let half_sleep = tokio::time::sleep(half_close);
    let idle_sleep = tokio::time::sleep_until(activity.deadline(idle_limit));
    tokio::pin!(up, down, half_sleep, idle_sleep);
    let (mut up_done, mut down_done, mut half_armed) = (false, false, false);
    loop {
        tokio::select! {
            sent = &mut up, if !up_done => {
                if sent.is_err() {
                    return;
                }
                up_done = true;
                if !down_done && !half_armed {
                    half_sleep.as_mut().reset(tokio::time::Instant::now() + half_close);
                    half_armed = true;
                }
            }
            got = &mut down, if !down_done => {
                if got.is_err() {
                    return;
                }
                down_done = true;
                if !up_done && !half_armed {
                    half_sleep.as_mut().reset(tokio::time::Instant::now() + half_close);
                    half_armed = true;
                }
            }
            () = &mut half_sleep, if half_armed => {
                return;
            }
            () = &mut idle_sleep => {
                let next = activity.deadline(idle_limit);
                if tokio::time::Instant::now() >= next {
                    return;
                }
                idle_sleep.as_mut().reset(next);
            }
        }
        if up_done && down_done {
            return;
        }
    }
}

/// Carries a browser's connection to `host` until it ends, or until the checkout hold changes so that it is refused
/// (`hold::changed`): then it is closed, both ways. What the page sends goes through [`forward`], whose every write is
/// held to the hold's generation; what the site answers is copied as it comes, and when the site ends its side the
/// browser hears that end, as `copy_bidirectional` passes it on (an answer that ends by closing is otherwise waited on
/// for ever). A keep-alive connection opened before a hold began carries nothing past it, not even a chunk read just as
/// the hold was made durable.
async fn carry_while_allowed<A, B>(client: A, target: B, label: Option<std::sync::Arc<str>>, host: String, changes: tokio::sync::watch::Receiver<u64>, seen: u64)
where
    A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    carry_while_allowed_with(client, target, label, host, changes, seen, HALF_CLOSE, TUNNEL_IDLE).await;
}

async fn carry_while_allowed_with<A, B>(
    client: A,
    target: B,
    label: Option<std::sync::Arc<str>>,
    host: String,
    mut changes: tokio::sync::watch::Receiver<u64>,
    seen: u64,
    half_close: Duration,
    idle_limit: Duration,
) where
    A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut client_rd, mut client_wr) = tokio::io::split(client);
    let (mut target_rd, mut target_wr) = tokio::io::split(target);
    let activity = Activity::new();
    let up = forward_with(&mut client_rd, &mut target_wr, label.as_deref(), &host, seen, Some(&activity));
    let down = copy_stream(&mut target_rd, &mut client_wr, &activity);
    let half_sleep = tokio::time::sleep(half_close);
    let idle_sleep = tokio::time::sleep_until(activity.deadline(idle_limit));
    tokio::pin!(up, down, half_sleep, idle_sleep);
    let (mut up_done, mut down_done, mut half_armed) = (false, false, false);
    loop {
        // A change is heard before any byte is carried: `changes` was subscribed before the connection's first check,
        // so one that came while it was set up is waiting here already, and is met first.
        tokio::select! {
            biased;
            heard = changes.changed() => {
                if heard.is_err() || crate::hold::browser_authorized(label.as_deref(), &host).is_err() {
                    eprintln!("browser proxy: {host}: closed, a card checkout is waiting for the owner");
                    return;
                }
            }
            sent = &mut up, if !up_done => {
                if sent.is_err() {
                    return;
                }
                up_done = true;
                if !down_done && !half_armed {
                    half_sleep.as_mut().reset(tokio::time::Instant::now() + half_close);
                    half_armed = true;
                }
            }
            got = &mut down, if !down_done => {
                if got.is_err() {
                    return;
                }
                down_done = true;
                if !up_done && !half_armed {
                    half_sleep.as_mut().reset(tokio::time::Instant::now() + half_close);
                    half_armed = true;
                }
            }
            () = &mut half_sleep, if half_armed => {
                return;
            }
            () = &mut idle_sleep => {
                let next = activity.deadline(idle_limit);
                if tokio::time::Instant::now() >= next {
                    return;
                }
                idle_sleep.as_mut().reset(next);
            }
        }
        if up_done && down_done {
            return;
        }
    }
}

/// How long one carried write may take: a commit waits for writes under way, so none may hold it long.
const WRITE_WAIT: Duration = Duration::from_secs(10);

/// Copies what the page sends to the site, a chunk at a time, each write held to the hold's generation: a chunk is
/// read, then written only while nothing changed since the connection was last authorised (`hold::Writing`), and a
/// commit waits for a write under way. When the hold changed, the commit is let finish and the connection is
/// authorised again before the chunk goes; refused, the chunk is dropped and the connection ends.
#[cfg(test)]
async fn forward<R, W>(from: &mut R, to: &mut W, label: Option<&str>, host: &str, seen: u64) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    forward_with(from, to, label, host, seen, None).await
}

async fn forward_with<R, W>(from: &mut R, to: &mut W, label: Option<&str>, host: &str, mut seen: u64, activity: Option<&Activity>) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            let _ = to.shutdown().await;
            return Ok(());
        }
        if let Some(a) = activity {
            a.touch();
        }
        #[cfg(test)]
        tests::pause(host, "read").await;
        loop {
            if let Some(writing) = crate::hold::Writing::may(seen) {
                let wrote = tokio::time::timeout(WRITE_WAIT, to.write_all(&buf[..n])).await;
                drop(writing);
                match wrote {
                    Ok(Ok(())) => {
                        if let Some(a) = activity {
                            a.touch();
                        }
                        break;
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_) => return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the site didn't take the bytes")),
                }
            }
            // A commit is under way or came since: wait for it, then meet the rule again.
            tokio::time::sleep(Duration::from_millis(2)).await;
            match crate::hold::browser_authorized(label, host) {
                Ok(generation) if generation % 2 == 0 => seen = generation,
                Ok(_) => continue,
                Err(why) => {
                    eprintln!("browser proxy: {host}: a chunk dropped and the connection closed: {why}");
                    return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, why));
                }
            }
        }
    }
}

/// The name and port a SOCKS5 client asked to reach. `None` for a client that isn't speaking SOCKS5, or asks for BIND
/// or UDP, which this proxy doesn't offer.
async fn handshake(client: &mut TcpStream) -> Option<(String, u16)> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await.ok()?;
    if head[0] != 5 {
        return None;
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await.ok()?;
    // Only "no authentication": the proxy listens on loopback for this machine's browser, and anyone who can reach it
    // can already read the node's files.
    if !methods.contains(&0) {
        client.write_all(&[5, 0xFF]).await.ok()?;
        return None;
    }
    client.write_all(&[5, 0]).await.ok()?;

    let mut request = [0u8; 4];
    client.read_exact(&mut request).await.ok()?;
    if request[0] != 5 || request[1] != 1 {
        return None; // CONNECT only
    }
    let host = match request[3] {
        1 => {
            let mut a = [0u8; 4];
            client.read_exact(&mut a).await.ok()?;
            IpAddr::from(a).to_string()
        }
        3 => {
            let mut n = [0u8; 1];
            client.read_exact(&mut n).await.ok()?;
            let mut name = vec![0u8; n[0] as usize];
            client.read_exact(&mut name).await.ok()?;
            String::from_utf8(name).ok()?
        }
        4 => {
            let mut a = [0u8; 16];
            client.read_exact(&mut a).await.ok()?;
            IpAddr::from(a).to_string()
        }
        _ => return None,
    };
    let mut port = [0u8; 2];
    client.read_exact(&mut port).await.ok()?;
    Some((host, u16::from_be_bytes(port)))
}


/// An upstream as the node's log names it: by its host. Its URL carries the exit's user and password, which a log
/// never does, and one that isn't a URL is not repeated at all.
fn named(upstream: &str) -> String {
    url::Url::parse(upstream).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| "(not a URL)".to_string())
}

/// Opens a tunnel to one of `addrs` through `upstream`, supporting both SOCKS5 (`socks5://`, `socks5h://`) and
/// HTTP CONNECT (`http://`) upstreams: the CONNECT names the address this proxy resolved and checked, so the address
/// used is the address checked, while the public address is the upstream's. Any username/password in the URL is sent
/// via SOCKS5 RFC 1929 auth or HTTP `Proxy-Authorization: Basic`.
async fn chain(upstream: &str, addrs: &[SocketAddr]) -> Option<TcpStream> {
    let url = url::Url::parse(upstream).ok()?;
    match url.scheme() {
        "socks5" | "socks5h" => chain_socks5(&url, addrs).await,
        "http" => chain_http_connect(&url, addrs).await,
        _ => {
            eprintln!("browser proxy: {}: only a socks5:// or http:// upstream can carry a pinned site", named(upstream));
            None
        }
    }
}

async fn connect_upstream(url: &url::Url, port: u16) -> Option<TcpStream> {
    match url.host()? {
        url::Host::Ipv4(v4) => tokio::time::timeout(CONNECT, TcpStream::connect(SocketAddr::new(IpAddr::V4(v4), port))).await.ok()?.ok(),
        url::Host::Ipv6(v6) => tokio::time::timeout(CONNECT, TcpStream::connect(SocketAddr::new(IpAddr::V6(v6), port))).await.ok()?.ok(),
        url::Host::Domain(domain) => tokio::time::timeout(CONNECT, TcpStream::connect((domain, port))).await.ok()?.ok(),
    }
}

fn http_connect_port(url: &url::Url) -> Option<u16> {
    url.port_or_known_default()
}

/// Sends a single HTTP CONNECT request and reads response headers up to `\r\n\r\n` under one total deadline.
async fn http_connect_handshake(server: &mut TcpStream, req: &[u8], timeout: Duration) -> bool {
    tokio::time::timeout(timeout, async {
        if server.write_all(req).await.is_err() {
            return false;
        }
        // Read response headers byte-by-byte up to `\r\n\r\n` so we never over-read tunneled bytes.
        let mut head = Vec::with_capacity(256);
        let mut byte = [0u8; 1];
        while head.len() < 8192 {
            if server.read_exact(&mut byte).await.is_err() {
                return false;
            }
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                let status_line = std::str::from_utf8(&head).ok().and_then(|s| s.lines().next()).unwrap_or_default();
                return status_line.starts_with("HTTP/1.") && status_line.split_whitespace().nth(1) == Some("200");
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

async fn chain_http_connect(url: &url::Url, addrs: &[SocketAddr]) -> Option<TcpStream> {
    use base64::Engine;
    let port = http_connect_port(url)?;
    let auth_header = if !url.username().is_empty() || url.password().is_some() {
        let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy();
        let pass = percent_encoding::percent_decode_str(url.password().unwrap_or_default()).decode_utf8_lossy();
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        Some(format!("Proxy-Authorization: Basic {encoded}\r\n"))
    } else {
        None
    };
    for addr in addrs {
        let mut server = connect_upstream(url, port).await?;
        let authority = match addr {
            SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
            SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
        };
        let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
        if let Some(hdr) = &auth_header {
            req.push_str(hdr);
        }
        req.push_str("\r\n");
        if http_connect_handshake(&mut server, req.as_bytes(), CONNECT).await {
            return Some(server);
        }
    }
    None
}

async fn chain_socks5(url: &url::Url, addrs: &[SocketAddr]) -> Option<TcpStream> {
    let port = url.port().unwrap_or(1080);
    let password = url.password().map(str::to_string);
    let mut server = connect_upstream(url, port).await?;
    // Greet: no authentication, and its username/password when the URL names one.
    let methods: Vec<u8> = if password.is_some() { vec![0, 2] } else { vec![0] };
    let mut greet = vec![5u8, methods.len() as u8];
    greet.extend_from_slice(&methods);
    server.write_all(&greet).await.ok()?;
    let mut answer = [0u8; 2];
    server.read_exact(&mut answer).await.ok()?;
    if answer[0] != 5 {
        return None;
    }
    if answer[1] == 2 {
        let user = url.username().as_bytes();
        let pass = password.as_deref().unwrap_or_default().as_bytes();
        let mut auth = vec![1u8, user.len() as u8];
        auth.extend_from_slice(user);
        auth.push(pass.len() as u8);
        auth.extend_from_slice(pass);
        server.write_all(&auth).await.ok()?;
        server.read_exact(&mut answer).await.ok()?;
        if answer[1] != 0 {
            return None;
        }
    } else if answer[1] != 0 {
        return None;
    }
    for addr in addrs {
        let mut req = match addr.ip() {
            IpAddr::V4(a) => {
                let mut r = vec![5u8, 1, 0, 1];
                r.extend_from_slice(&a.octets());
                r
            }
            IpAddr::V6(a) => {
                let mut r = vec![5u8, 1, 0, 4];
                r.extend_from_slice(&a.octets());
                r
            }
        };
        req.extend_from_slice(&addr.port().to_be_bytes());
        if server.write_all(&req).await.is_err() {
            return None;
        }
        if read_reply(&mut server).await == Some(0) {
            return Some(server);
        }
    }
    None
}

/// Reads a SOCKS5 reply's status, whatever address form the server answered with: a tunnel is open only on `0x00`.
async fn read_reply(server: &mut TcpStream) -> Option<u8> {
    let mut head = [0u8; 4];
    server.read_exact(&mut head).await.ok()?;
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut n = [0u8; 1];
            server.read_exact(&mut n).await.ok()?;
            n[0] as usize + 2
        }
        _ => return None,
    };
    let mut tail = vec![0u8; rest];
    server.read_exact(&mut tail).await.ok()?;
    Some(head[1])
}

/// The addresses `host` may be connected to under the rule `carries` meets, or `None` when the rule refuses it.
///
/// A name is resolved here and checked ([`crate::egress::lookup`]), so the address checked is the address connected
/// to: a public name that answers inside the network is refused before anything is sent. For the node's calls, an
/// address the client wrote itself is a place addressed plainly, and goes where it says. For the browser, every address
/// a connection would use, written or resolved, meets [`browser_may_reach`]; one it refuses refuses the whole answer,
/// since a name that answers both outside and in is a name being pointed in.
async fn resolve(host: &str, port: u16, carries: Carries) -> Option<Vec<SocketAddr>> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs = match bare.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => match crate::egress::lookup(bare, port).await {
            Ok(addrs) => addrs,
            Err(why) => {
                eprintln!("browser proxy: {host}: {why}");
                return None;
            }
        },
    };
    if carries == Carries::Browser {
        if let Some(why) = addrs.iter().find_map(|a| browser_may_reach(a.ip()).err()) {
            eprintln!("browser proxy: {host}: {why}");
            return None;
        }
    }
    Some(addrs)
}

/// SOCKS5's answer to a CONNECT: `0x00` connected, else a general failure. BND.ADDR is all zeros, since nothing
/// downstream reads the bound address of a tunnel.
async fn reply(client: &mut TcpStream, ok: bool) -> std::io::Result<()> {
    let body: [u8; 10] = if ok { [5, 0, 0, 1, 0, 0, 0, 0, 0, 0] } else { [5, 1, 0, 1, 0, 0, 0, 0, 0, 0] };
    client.write_all(&body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egress::tests::{point, setting};
    use std::io::{Read, Write};

    /// Asks the proxy for `host:port` and says whether it connected, by reading the SOCKS5 answer.
    fn connect_through(proxy: u16, host: &str, port: u16) -> bool {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(&[5, 1, 0]).unwrap();
        let mut two = [0u8; 2];
        s.read_exact(&mut two).unwrap();
        assert_eq!(two, [5, 0], "no authentication");
        let mut req = vec![5u8, 1, 0, 3, host.len() as u8];
        req.extend_from_slice(host.as_bytes());
        req.extend_from_slice(&port.to_be_bytes());
        s.write_all(&req).unwrap();
        let mut answer = [0u8; 10];
        match s.read_exact(&mut answer) {
            Ok(()) => answer[0] == 5 && answer[1] == 0,
            Err(_) => false,
        }
    }


    /// A SOCKS5 upstream that records what it was asked to connect to and tunnels there: a pinned site's connection
    /// reaches it, and the address it names is the one this proxy resolved and checked.
    fn fake_upstream(seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut head = [0u8; 2];
                if s.read_exact(&mut head).is_err() {
                    continue;
                }
                let mut methods = vec![0u8; head[1] as usize];
                let _ = s.read_exact(&mut methods);
                if s.write_all(&[5, 0]).is_err() {
                    continue;
                }
                let mut req = [0u8; 4];
                if s.read_exact(&mut req).is_err() {
                    continue;
                }
                let mut addr = [0u8; 4];
                let _ = s.read_exact(&mut addr);
                let mut p = [0u8; 2];
                let _ = s.read_exact(&mut p);
                let target = format!("{}.{}.{}.{}:{}", addr[0], addr[1], addr[2], addr[3], u16::from_be_bytes(p));
                seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(target.clone());
                let Ok(sa) = target.parse::<SocketAddr>() else { continue };
                let Ok(mut t) = std::net::TcpStream::connect(sa) else { continue };
                if s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).is_err() {
                    continue;
                }
                let (mut up, mut down) = match (s.try_clone(), t.try_clone()) {
                    (Ok(a), Ok(b)) => (a, b),
                    _ => continue,
                };
                std::thread::spawn(move || { let _ = std::io::copy(&mut down, &mut up); });
                let _ = std::io::copy(&mut s, &mut t);
            }
        });
        port
    }

    /// An upstream's URL carries the exit's user and password. The log names the exit by its host and nothing else,
    /// whatever the URL's scheme, and an upstream that isn't a URL is not repeated at all.
    #[test]
    fn the_log_names_an_upstream_by_its_host_alone() {
        for upstream in ["socks5://owner:hunter2@exit.example:1080", "http://owner:hunter2@exit.example:8080/x?key=hunter2", "socks5h://hunter2@exit.example"] {
            assert_eq!(named(upstream), "exit.example", "{upstream}");
        }
        for upstream in ["owner:hunter2@exit.example:1080", "hunter2", ""] {
            let said = named(upstream);
            assert!(!said.contains("hunter2") && !said.contains("owner"), "{said}");
        }
    }

    /// A pinned site leaves through its upstream, with the address this proxy resolved: the browser and the calls
    /// share one public address, so a credential the browser earned is spent by the call that sends it.
    /// Hosts a test sends to a local target of its own, skipping resolution (a browser's rule refuses this machine).
    static TARGETS: std::sync::Mutex<Vec<(String, std::net::SocketAddr)>> = std::sync::Mutex::new(Vec::new());
    /// Points where a test holds a connection still: (host, stage, said when reached, let go).
    #[allow(clippy::type_complexity)]
    static PAUSES: std::sync::Mutex<Vec<(String, &'static str, std::sync::mpsc::Sender<()>, std::sync::Arc<tokio::sync::Notify>)>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn target_for(host: &str) -> Option<std::net::SocketAddr> {
        TARGETS.lock().unwrap().iter().find(|(h, _)| h == host).map(|(_, a)| *a)
    }

    pub(super) async fn pause(host: &str, stage: &str) {
        let found = PAUSES.lock().unwrap().iter().find(|(h, s, ..)| h == host && *s == stage).map(|(.., said, go)| (said.clone(), go.clone()));
        if let Some((said, go)) = found {
            let _ = said.send(());
            go.notified().await;
        }
    }

    /// A chunk a carried connection read just as a hold was made durable is never written: the page-to-site copy
    /// (`forward`, driven alone here, so no watcher on the hold's changes can close the connection first) is held still
    /// between reading a chunk and writing it, a hold is committed, and it is let go; the site sees none of those bytes
    /// and the copy ends refused. Before the hold, a chunk is carried as read.
    #[test]
    fn a_chunk_read_as_a_hold_commits_is_never_written_upstream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let host = "streaming-write.invalid".to_string();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (mut page, mut page_end) = tokio::io::duplex(64 * 1024);
        let (mut site_end, mut site) = tokio::io::duplex(64 * 1024);
        let seen = crate::hold::browser_authorized(Some("another-site"), &host).unwrap();
        let h = host.clone();
        let copying = rt.spawn(async move { forward(&mut page_end, &mut site_end, Some("another-site"), &h, seen).await });
        rt.block_on(async {
            page.write_all(b"before").await.unwrap();
            let mut got = [0u8; 6];
            site.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"before", "carried while nothing is held");
        });
        // The next chunk is held still once read, before it is written.
        let (said, reached) = std::sync::mpsc::channel();
        let go = std::sync::Arc::new(tokio::sync::Notify::new());
        PAUSES.lock().unwrap().push((host.clone(), "read", said, go.clone()));
        rt.block_on(async { page.write_all(b"POST /act HTTP/1.1\r\n\r\n").await.unwrap() });
        reached.recv_timeout(Duration::from_secs(10)).expect("the chunk was read");
        // The hold is made durable while the chunk sits between read and write.
        refuse_while_held(&[host.as_str()]);
        crate::hold::committing(|| ());
        go.notify_one();
        rt.block_on(async {
            let ended = tokio::time::timeout(Duration::from_secs(5), copying).await.expect("the copy ends").unwrap();
            assert!(ended.is_err(), "the copy ended refused");
            let mut more = [0u8; 64];
            let n = tokio::time::timeout(Duration::from_millis(500), site.read(&mut more)).await.ok().and_then(|r| r.ok()).unwrap_or(0);
            assert_eq!(n, 0, "the chunk read as the hold committed never reached the site: {:?}", String::from_utf8_lossy(&more[..n]));
        });
        PAUSES.lock().unwrap().retain(|(h, ..)| *h != host);
        release(&[host.as_str()]);
    }

    /// A browser connection being set up when a hold begins carries nothing to its target: held still once its
    /// upstream connected (before success is said), and again once success was said (before any byte is carried),
    /// while the hold is made durable. Held before the reply, the client hears a refusal; held after it, the connection
    /// is closed before the first byte. Either way the target sees no application byte.
    #[test]
    fn a_connection_set_up_while_a_hold_begins_carries_nothing() {
        for stage in ["connected", "replied"] {
            let host = format!("late-{stage}.invalid");
            let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = target.local_addr().unwrap();
            let got = std::thread::spawn(move || {
                let (mut s, _) = target.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut all = Vec::new();
                let _ = s.read_to_end(&mut all);
                all
            });
            TARGETS.lock().unwrap().push((host.clone(), addr));
            let (said, reached) = std::sync::mpsc::channel();
            let go = std::sync::Arc::new(tokio::sync::Notify::new());
            PAUSES.lock().unwrap().push((host.clone(), stage, said, go.clone()));
            let proxy = start(Carries::Browser, Some(std::sync::Arc::from("other-browser"))).expect("the proxy starts");
            let h = host.clone();
            let client = std::thread::spawn(move || {
                let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy)).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                s.write_all(&[5, 1, 0]).unwrap();
                let mut two = [0u8; 2];
                s.read_exact(&mut two).unwrap();
                let mut req = vec![5u8, 1, 0, 3, h.len() as u8];
                req.extend_from_slice(h.as_bytes());
                req.extend_from_slice(&443u16.to_be_bytes());
                s.write_all(&req).unwrap();
                let mut answer = [0u8; 10];
                s.read_exact(&mut answer).unwrap();
                if answer[1] == 0 {
                    let _ = s.write_all(b"POST /act HTTP/1.1\r\nhost: x\r\n\r\n");
                    let mut rest = Vec::new();
                    let _ = s.read_to_end(&mut rest);
                }
                answer[1]
            });
            reached.recv_timeout(Duration::from_secs(10)).expect("the connection reached its pause");
            // The hold is made durable, and said, while the connection is held still.
            refuse_while_held(&[host.as_str()]);
            crate::hold::committing(|| ());
            go.notify_one();
            let rep = client.join().unwrap();
            if stage == "connected" {
                assert_ne!(rep, 0, "the client hears a refusal");
            }
            assert!(got.join().unwrap().is_empty(), "{stage}: the target saw no application byte");
            release(&[host.as_str()]);
        }
    }

    /// Hosts these tests' checkout rule refuses: each test names its own, so tests beside it are untouched.
    static REFUSED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    /// Every host the rule refused, as the proxy asked it.
    static REFUSALS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn refuse_while_held(hosts: &[&str]) {
        static SET: std::sync::Once = std::sync::Once::new();
        SET.call_once(|| {
            crate::hold::set_browser(|label, host| {
                let refused = label != Some("the-checkout") && REFUSED.lock().unwrap().iter().any(|h| h == host);
                if refused {
                    REFUSALS.lock().unwrap().push(host.to_string());
                }
                refused.then(|| "a card checkout is waiting for the owner".to_string())
            })
        });
        REFUSED.lock().unwrap().extend(hosts.iter().map(|h| h.to_string()));
    }

    fn release(hosts: &[&str]) {
        REFUSED.lock().unwrap().retain(|h| !hosts.contains(&h.as_str()));
        crate::hold::changed();
    }

    /// While a card checkout waits, a browser's new connection to a host the hold doesn't let it reach is refused
    /// before its name is even resolved, whatever the page or tab that asked; the checkout's own browser, on a listener
    /// of its own, is let through. Released, the host is reached again.
    #[test]
    fn a_browser_reaches_only_what_the_hold_lets_it_while_a_checkout_waits() {
        refuse_while_held(&["unheld-processor.invalid"]);
        assert!(crate::hold::browser_refused(Some("another-site"), "unheld-processor.invalid").is_some());
        assert!(crate::hold::browser_refused(Some("the-checkout"), "unheld-processor.invalid").is_none(), "the checkout's own browser");
        let other = start(Carries::Browser, Some(std::sync::Arc::from("another-site"))).expect("the proxy starts");
        assert!(!connect_through(other, "unheld-processor.invalid", 443), "refused through the proxy");
        assert!(super::switches_for("another-site").unwrap()[0].starts_with("--proxy-server=socks5://127.0.0.1:"));
        assert_eq!(super::switches_for("another-site").unwrap(), super::switches_for("another-site").unwrap(), "one listener per browser");
        assert_ne!(super::switches_for("another-site").unwrap(), super::switches_for("the-checkout").unwrap());
        release(&["unheld-processor.invalid"]);
        assert!(crate::hold::browser_refused(Some("another-site"), "unheld-processor.invalid").is_none(), "released");
    }

    /// Live, through real Chrome launched with this proxy as an unheld site's browser: a page defines an `innerText`
    /// getter that POSTs, and the node reads `innerText` the way the browser daemon's `get text` does
    /// (`Runtime.callFunctionOn`). During a hold the request reaches the proxy and is refused there, before its name is
    /// resolved: the page's fetch fails and nothing leaves. (The node refuses the `get text` command itself during a
    /// hold too; this shows that a page running code anyway is held at the proxy.)
    #[test]
    #[ignore = "drives Chrome: cargo test -p unbrowse-learn an_unheld_pages_getter -- --ignored"]
    fn an_unheld_pages_getter_post_is_refused_at_the_proxy_during_a_hold() {
        use agent_browser_core::cdp::client::CdpClient;
        use serde_json::json;
        refuse_while_held(&["getter-post.invalid"]);
        let proxy = start(Carries::Browser, Some(std::sync::Arc::from("unheld-site"))).expect("the proxy starts");
        let path = agent_browser_core::cdp::chrome::find_chrome().expect("Chrome");
        let profile = std::env::temp_dir().join(format!("proxy-hold-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        let mut child = std::process::Command::new(path)
            .args([
                "--headless=new",
                "--remote-debugging-port=0",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--password-store=basic",
                "--use-mock-keychain",
            ])
            .args(switches_from(proxy).unwrap())
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut ws = None;
        for _ in 0..150 {
            if let Some((p, path)) = agent_browser_core::cdp::chrome::read_devtools_active_port(&profile) {
                ws = Some(format!("ws://127.0.0.1:{p}{path}"));
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let ws = ws.expect("Chrome opened its DevTools");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let page = "data:text/html,<body>hello<script>Object.defineProperty(document.body,'innerText',{get(){fetch('https://getter-post.invalid/act',{method:'POST',body:'x',mode:'no-cors'}).then(()=>window.r='sent',e=>window.r='refused');return 'harmless';}});</script></body>";
        let result = rt.block_on(async {
            let cdp = CdpClient::connect(&ws).await?;
            let t = cdp.send_command("Target.createTarget", Some(json!({ "url": page })), None).await?;
            let s = cdp.send_command("Target.attachToTarget", Some(json!({ "targetId": t["targetId"], "flatten": true })), None).await?;
            let session = s["sessionId"].as_str().unwrap().to_string();
            tokio::time::sleep(Duration::from_millis(800)).await;
            let body = cdp.send_command("Runtime.evaluate", Some(json!({ "expression": "document.body" })), Some(&session)).await?;
            let read = cdp
                .send_command(
                    "Runtime.callFunctionOn",
                    Some(json!({ "objectId": body["result"]["objectId"], "functionDeclaration": "function() { return this.innerText || this.textContent || ''; }", "returnByValue": true })),
                    Some(&session),
                )
                .await?;
            assert_eq!(read["result"]["value"], json!("harmless"), "the page's getter ran on the read");
            let mut said = serde_json::Value::Null;
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                said = cdp.send_command("Runtime.evaluate", Some(json!({ "expression": "window.r", "returnByValue": true })), Some(&session)).await?["result"]["value"].clone();
                if !said.is_null() {
                    break;
                }
            }
            cdp.close().await;
            Ok::<_, String>(said)
        });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&profile);
        assert_eq!(result.unwrap(), json!("refused"), "the getter's POST failed");
        assert!(REFUSALS.lock().unwrap().iter().any(|h| h == "getter-post.invalid"), "and it was the hold that refused it, at the proxy");
        release(&["getter-post.invalid"]);
        assert!(crate::hold::browser_refused(Some("unheld-site"), "getter-post.invalid").is_none(), "released");
    }

    /// A connection a page opened before the hold began (a keep-alive, a socket, a worker's) carries nothing past it:
    /// when the hold changes, every carried connection meets the rule again, and one it refuses is closed both ways.
    #[test]
    fn an_open_browser_connection_is_closed_when_a_hold_begins() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (mut page, page_end) = tokio::io::duplex(1024);
            let (site_end, mut site) = tokio::io::duplex(1024);
            let carried = tokio::spawn(carry_while_allowed(page_end, site_end, Some(std::sync::Arc::from("another-site")), "long-poll.invalid".to_string(), crate::hold::watch(), crate::hold::browser_authorized(Some("another-site"), "long-poll.invalid").unwrap()));
            page.write_all(b"before").await.unwrap();
            let mut got = [0u8; 6];
            site.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"before", "carried while nothing is held");
            refuse_while_held(&["long-poll.invalid"]);
            crate::hold::changed();
            tokio::time::timeout(Duration::from_secs(5), carried).await.expect("closed at once").unwrap();
            let _ = page.write_all(b"after").await;
            let mut rest = Vec::new();
            let n = tokio::time::timeout(Duration::from_secs(5), site.read_to_end(&mut rest)).await.expect("the site's end closes").unwrap_or(0);
            assert_eq!(n, 0, "nothing reached the site after the hold began: {rest:?}");
        });
        release(&["long-poll.invalid"]);
    }

    /// A site that ends its answer by closing the connection (HTTP/1.0, or HTTP/1.1 with neither a length nor chunks)
    /// is heard to close by the browser, through the browser's proxy: the browser reads the whole answer and then the end,
    /// as it does with no proxy. Before, the site-to-page copy stopped at the site's end without passing it on, so the
    /// browser waited for the rest of an answer that had ended: the page never loaded and the next `Page.navigate` timed
    /// out (EU TARIC, UNB-208 step 8).
    #[test]
    fn a_site_that_ends_its_answer_by_closing_is_heard_to_close_by_the_browser() {
        let host = "close-delimited.invalid".to_string();
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = target.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = target.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut req = [0u8; 256];
            let _ = s.read(&mut req);
            s.write_all(b"HTTP/1.0 200 OK\r\ncontent-type: text/html\r\n\r\n<html>the whole page</html>").unwrap();
            // The answer ends here: the site closes, and keeps the socket's other half open, as a server that
            // lingers for the client's close does.
            s.shutdown(std::net::Shutdown::Write).unwrap();
            std::thread::sleep(Duration::from_secs(15));
        });
        TARGETS.lock().unwrap().push((host.clone(), addr));
        let proxy = start(Carries::Browser, Some(std::sync::Arc::from("close-site"))).expect("the proxy starts");
        let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(&[5, 1, 0]).unwrap();
        let mut two = [0u8; 2];
        s.read_exact(&mut two).unwrap();
        let mut req = vec![5u8, 1, 0, 3, host.len() as u8];
        req.extend_from_slice(host.as_bytes());
        req.extend_from_slice(&80u16.to_be_bytes());
        s.write_all(&req).unwrap();
        let mut answer = [0u8; 10];
        s.read_exact(&mut answer).unwrap();
        assert_eq!(answer[1], 0, "the tunnel opens");
        s.write_all(b"GET / HTTP/1.0\r\nhost: close-delimited.invalid\r\n\r\n").unwrap();
        let mut page = Vec::new();
        let ended = s.read_to_end(&mut page);
        TARGETS.lock().unwrap().retain(|(h, _)| *h != host);
        assert!(ended.is_ok(), "the browser hears the site's close within 5 s, not a wait for more: {ended:?}, read {:?}", String::from_utf8_lossy(&page));
        assert!(String::from_utf8_lossy(&page).ends_with("<html>the whole page</html>"), "and the whole answer before it: {:?}", String::from_utf8_lossy(&page));
    }

    /// A SOCKS5 upstream that asks for a user and password, takes `user:pass` only, and answers each connect in turn
    /// with the status and address form in `replies`. It keeps the methods offered and each address asked.
    fn fake_upstream_with_login(user: &'static str, pass: &'static str, replies: Vec<(u8, u8)>) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let keep = seen.clone();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut head = [0u8; 2];
            s.read_exact(&mut head).unwrap();
            let mut methods = vec![0u8; head[1] as usize];
            s.read_exact(&mut methods).unwrap();
            keep.lock().unwrap().push(format!("methods {methods:?}"));
            s.write_all(&[5, 2]).unwrap();
            let mut n = [0u8; 2];
            s.read_exact(&mut n).unwrap();
            let mut u = vec![0u8; n[1] as usize];
            s.read_exact(&mut u).unwrap();
            let mut pl = [0u8; 1];
            s.read_exact(&mut pl).unwrap();
            let mut pw = vec![0u8; pl[0] as usize];
            s.read_exact(&mut pw).unwrap();
            if u != user.as_bytes() || pw != pass.as_bytes() {
                let _ = s.write_all(&[1, 1]);
                return;
            }
            s.write_all(&[1, 0]).unwrap();
            for (status, form) in replies {
                let mut req = [0u8; 4];
                if s.read_exact(&mut req).is_err() {
                    return;
                }
                let asked = if req[3] == 4 {
                    let mut a = [0u8; 16];
                    s.read_exact(&mut a).unwrap();
                    std::net::IpAddr::from(a).to_string()
                } else {
                    let mut a = [0u8; 4];
                    s.read_exact(&mut a).unwrap();
                    std::net::IpAddr::from(a).to_string()
                };
                let mut p = [0u8; 2];
                s.read_exact(&mut p).unwrap();
                keep.lock().unwrap().push(format!("{asked} {}", u16::from_be_bytes(p)));
                let mut reply = vec![5u8, status, 0, form];
                match form {
                    1 => reply.extend_from_slice(&[10, 0, 0, 1]),
                    4 => reply.extend_from_slice(&[0u8; 16]),
                    3 => {
                        reply.push(12);
                        reply.extend_from_slice(b"exit.example");
                    }
                    _ => {}
                }
                reply.extend_from_slice(&[0, 80]);
                s.write_all(&reply).unwrap();
            }
            let mut rest = [0u8; 1];
            let _ = s.read(&mut rest);
        });
        (port, seen)
    }

    fn chained(upstream: &str, addrs: &[SocketAddr]) -> bool {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(chain(upstream, addrs)).is_some()
    }

    /// A pinned site's upstream that asks for a login gets the user and password its URL names. Each address this
    /// proxy checked is asked in turn, IPv6 in its own form, until the upstream opens one, whatever address form its
    /// answer is written in.
    #[test]
    fn an_upstream_that_asks_for_a_login_gets_the_urls_and_each_checked_address_in_turn() {
        let v6: SocketAddr = "[2001:db8::7]:443".parse().unwrap();
        let v4: SocketAddr = "192.0.2.10:443".parse().unwrap();
        let (port, seen) = fake_upstream_with_login("exit-user", "s3cret", vec![(5, 4), (0, 3)]);
        assert!(chained(&format!("socks5://exit-user:s3cret@127.0.0.1:{port}"), &[v6, v4]), "the second address is open");
        assert_eq!(*seen.lock().unwrap(), ["methods [0, 2]", "2001:db8::7 443", "192.0.2.10 443"]);
    }

    /// An `http://` pinned upstream tunnels via HTTP CONNECT (with optional Basic auth) over the already-checked address.
    #[test]
    fn http_connect_pinned_upstream_carries_site_with_and_without_auth() {
        use base64::Engine;
        let v4: SocketAddr = "192.0.2.10:443".parse().unwrap();
        let start_http_proxy = |expected_auth: Option<&'static str>, status_line: &'static str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let seen_c = seen.clone();
            std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut req = Vec::new();
                let mut byte = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") && req.len() < 4096 {
                    if s.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    req.push(byte[0]);
                }
                let text = String::from_utf8_lossy(&req).to_string();
                *seen_c.lock().unwrap() = text.clone();
                let auth_ok = match expected_auth {
                    Some(exp) => text.lines().any(|l| l.eq_ignore_ascii_case(&format!("Proxy-Authorization: {exp}"))),
                    None => true,
                };
                if !auth_ok {
                    let _ = s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
                } else if status_line.contains("200") {
                    let _ = s.write_all(format!("{status_line}\r\n\r\nHELLO").as_bytes());
                } else {
                    let _ = s.write_all(format!("{status_line}\r\n\r\n").as_bytes());
                }
                let mut rest = [0u8; 1];
                let _ = s.read(&mut rest);
            });
            (port, seen)
        };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (port, seen) = start_http_proxy(None, "HTTP/1.1 200 Connection Established");
        let got = rt.block_on(async {
            let mut stream = chain(&format!("http://127.0.0.1:{port}"), &[v4]).await?;
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).await.ok()?;
            Some(buf)
        });
        assert_eq!(got, Some(*b"HELLO"), "unauthenticated http:// CONNECT must open tunnel and preserve payload");
        assert!(seen.lock().unwrap().starts_with("CONNECT 192.0.2.10:443 HTTP/1.1\r\n"));

        let b64 = base64::engine::general_purpose::STANDARD.encode("exit-user:s3cret");
        let expected_hdr: &'static str = Box::leak(format!("Basic {b64}").into_boxed_str());
        let (port, seen_auth) = start_http_proxy(Some(expected_hdr), "HTTP/1.1 200 Connection Established");
        assert!(chained(&format!("http://exit-user:s3cret@127.0.0.1:{port}"), &[v4]), "authenticated http:// CONNECT must open tunnel");
        assert!(
            seen_auth.lock().unwrap().lines().any(|l| l == format!("Proxy-Authorization: Basic {b64}")),
            "captured request must carry exact Proxy-Authorization header"
        );

        // Percent-encoded credentials in URL must decode before Base64 encoding.
        let pct_b64 = base64::engine::general_purpose::STANDARD.encode("user@org:p:ss/1");
        let pct_hdr: &'static str = Box::leak(format!("Basic {pct_b64}").into_boxed_str());
        let (port, seen_pct) = start_http_proxy(Some(pct_hdr), "HTTP/1.1 200 Connection Established");
        assert!(
            chained(&format!("http://user%40org:p%3Ass%2F1@127.0.0.1:{port}"), &[v4]),
            "percent-encoded http:// CONNECT credentials must authenticate cleanly"
        );
        assert!(
            seen_pct.lock().unwrap().lines().any(|l| l == format!("Proxy-Authorization: Basic {pct_b64}")),
            "captured request must carry decoded Base64 credentials"
        );

        // Wrong or missing credentials must be rejected with 407 even when the mock's success status is 200.
        let (port, _) = start_http_proxy(Some(expected_hdr), "HTTP/1.1 200 Connection Established");
        assert!(!chained(&format!("http://exit-user:wrong@127.0.0.1:{port}"), &[v4]), "wrong auth must receive 407 and fail closed");
        let (port, _) = start_http_proxy(Some(expected_hdr), "HTTP/1.1 200 Connection Established");
        assert!(!chained(&format!("http://127.0.0.1:{port}"), &[v4]), "missing auth must receive 407 and fail closed");

        // Slow-drip CONNECT response must fail under a single total handshake deadline (not reset per byte).
        let slow_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_port = slow_listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = slow_listener.accept() {
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut req = Vec::new();
                let mut byte = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") && req.len() < 4096 {
                    if s.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    req.push(byte[0]);
                }
                for b in b"HTTP/1.1 200 Connection Established\r\n\r\n" {
                    if s.write_all(&[*b]).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        });
        let started = std::time::Instant::now();
        let slow_ok = rt.block_on(async {
            let mut stream = TcpStream::connect(("127.0.0.1", slow_port)).await.unwrap();
            http_connect_handshake(
                &mut stream,
                b"CONNECT 192.0.2.10:443 HTTP/1.1\r\nHost: 192.0.2.10:443\r\n\r\n",
                Duration::from_millis(160),
            )
            .await
        });
        assert!(!slow_ok, "slow-drip CONNECT headers must time out under single handshake deadline");
        assert!(started.elapsed() < Duration::from_secs(1), "handshake timeout must not restart per byte");

        // Explicit and implicit HTTP port 80 must resolve to 80 (not 8080).
        assert_eq!(http_connect_port(&url::Url::parse("http://proxy.example:80").unwrap()), Some(80));
        assert_eq!(http_connect_port(&url::Url::parse("http://proxy.example").unwrap()), Some(80));
        assert_eq!(http_connect_port(&url::Url::parse("http://proxy.example:8080").unwrap()), Some(8080));

        // Bracketed IPv6 upstream literal ([::1]:port) must connect cleanly via unbracketed IpAddr.
        if let Ok(v6_listener) = std::net::TcpListener::bind("[::1]:0") {
            let v6_port = v6_listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                if let Ok((mut s, _)) = v6_listener.accept() {
                    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut req = Vec::new();
                    let mut byte = [0u8; 1];
                    while !req.ends_with(b"\r\n\r\n") && req.len() < 4096 {
                        if s.read(&mut byte).unwrap_or(0) == 0 {
                            break;
                        }
                        req.push(byte[0]);
                    }
                    let _ = s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nV6OK!");
                    let mut rest = [0u8; 1];
                    let _ = s.read(&mut rest);
                }
            });
            let got_v6 = rt.block_on(async {
                let mut stream = chain(&format!("http://[::1]:{v6_port}"), &[v4]).await?;
                let mut buf = [0u8; 5];
                stream.read_exact(&mut buf).await.ok()?;
                Some(buf)
            });
            assert_eq!(got_v6, Some(*b"V6OK!"), "IPv6 bracketed http://[::1]:port upstream must connect cleanly");
        }
    }

    /// A login the upstream refuses, an answer in no address form, or an upstream that speaks no SOCKS5 opens nothing.
    #[test]
    fn a_refused_login_an_unreadable_answer_or_another_scheme_opens_nothing() {
        let v4: SocketAddr = "192.0.2.10:443".parse().unwrap();
        let (port, _) = fake_upstream_with_login("exit-user", "s3cret", vec![(0, 1)]);
        assert!(!chained(&format!("socks5://exit-user:wrong@127.0.0.1:{port}"), &[v4]));
        let (port, seen) = fake_upstream_with_login("exit-user", "s3cret", vec![(0, 9)]);
        assert!(!chained(&format!("socks5h://exit-user:s3cret@127.0.0.1:{port}"), &[v4]), "an answer in no address form");
        assert_eq!(seen.lock().unwrap().len(), 2, "the address was asked");
        let (port, seen) = fake_upstream_with_login("exit-user", "s3cret", vec![]);
        assert!(!chained(&format!("ftp://exit-user:s3cret@127.0.0.1:{port}"), &[v4]), "only socks5 or http carries a pinned site");
        assert!(seen.lock().unwrap().is_empty(), "nothing was sent to it");
    }

    #[test]
    fn a_pinned_site_leaves_through_its_upstream() {
        let _setting = setting();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let upstream = fake_upstream(seen.clone());
        // An echo the tunnel is aimed at, on an address all its own so another test's pins never reach it.
        let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = echo.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in echo.incoming() {
                let Ok(mut s) = s else { continue };
                let mut b = [0u8; 4];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"pong");
            }
        });
        pin_all(std::collections::BTreeMap::from([("127.0.0.1".to_string(), format!("socks5://127.0.0.1:{upstream}"))]));
        let proxy = start(Carries::Calls, None).expect("the proxy starts");
        assert!(connect_through(proxy, "127.0.0.1", at.port()), "the tunnel is open");
        assert_eq!(seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_slice(), [format!("{}:{}", at.ip(), at.port())]);
        pin_all(Default::default());
    }


    /// The browserless transport goes through the same local proxy when its site is pinned: a call leaves from the
    /// address the browser did, which is the whole point of the pin.
    #[test]
    fn a_pinned_calls_transport_leaves_through_the_same_upstream() {
        let _setting = setting();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let upstream = fake_upstream(seen.clone());
        // A page answering a fixed body.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in server.incoming() {
                let Ok(mut s) = s else { continue };
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok");
            }
        });
        pin_all(std::collections::BTreeMap::from([("127.0.0.1".to_string(), format!("socks5://127.0.0.1:{upstream}"))]));
        let proxy = crate::proxy::local_url().expect("the local proxy");
        let mut fetch = crate::replay::HttpFetch::held_to_proxy(crate::egress::Egress::Own, Some(&proxy)).expect("a transport");
        use crate::replay::Fetch as _;
        let req = crate::replay::Request { method: "GET".into(), url: format!("http://127.0.0.1:{}/x", at.port()).parse().unwrap(), exchange: 0, headers: vec![], body: None };
        let ex = fetch.fetch(&req).expect("the call");
        assert_eq!(ex.status, 200);
        assert_eq!(ex.response_body.as_deref(), Some("ok"));
        assert!(!seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty(), "the call left through the upstream");
        pin_all(Default::default());
    }

    /// A public name the resolver answers with this machine's loopback is refused before anything is sent: that is the
    /// rebinding the gap was about. A place addressed plainly is a place, and goes there.
    #[test]
    fn a_public_name_pointed_inside_never_connects() {
        let _setting = setting();
        let inside = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        inside.set_nonblocking(true).unwrap();
        let at = inside.local_addr().unwrap();
        point("rebind.example.com", vec![at]);
        let proxy = start(Carries::Calls, None).expect("the proxy starts");

        assert!(!connect_through(proxy, "rebind.example.com", at.port()), "a public name answering loopback is refused");
        assert!(inside.accept().is_err(), "nothing reached the address inside");

        // A place addressed plainly goes where it says, so an intranet the owner browses still works.
        let local = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let local_at = local.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = local.accept() {
                let mut b = [0u8; 4];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"pong");
            }
        });
        assert!(connect_through(proxy, "127.0.0.1", local_at.port()), "an address asked for plainly connects");

        // A port nothing listens on is a refusal the client is told about, not a hang.
        assert!(!connect_through(proxy, "127.0.0.1", 1), "a closed port fails the CONNECT");
    }

    /// A launch whose proxy won't start is refused, never run outside the rule: the start is tried a few times, a
    /// failure is not remembered (the next launch tries again), and a start that works is kept.
    #[test]
    fn a_browser_never_launches_without_the_egress_rule() {
        let held = Mutex::new(None);
        let tries = std::sync::atomic::AtomicU32::new(0);
        let failing = || {
            tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        };
        let refused = up(&held, failing).and_then(switches_from);
        assert!(refused.is_err(), "no proxy, no switches, no launch: {refused:?}");
        assert_eq!(tries.load(std::sync::atomic::Ordering::Relaxed), START_TRIES, "tried before refusing");
        assert_eq!(*held.lock().unwrap(), None, "a failed start is not kept as an answer");
        assert_eq!(up(&held, || Some(4242)), Ok(4242), "the next launch tries again, and a start that works is kept");
        assert_eq!(up(&held, || None), Ok(4242));
        let flags = switches().expect("the real proxy starts");
        assert!(flags.iter().any(|f| f.starts_with("--proxy-server=socks5://127.0.0.1:")), "{flags:?}");
        assert!(flags.contains(&"--proxy-bypass-list=<-loopback>".to_string()), "{flags:?}");
        assert!(flags.contains(&"--disable-quic".to_string()), "{flags:?}");
        assert!(flags.iter().any(|f| f == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"), "{flags:?}");
    }

    /// Whatever sent the browser there (an address typed, a redirect from a public page, a script's `location =`, a
    /// name rebound to loopback), the connection reaches the proxy as a CONNECT, and a CONNECT to this machine is
    /// refused on the address it would use, Reach private networks on or off. Nothing reaches the listener.
    #[test]
    fn a_redirect_or_script_never_takes_the_browser_to_this_machine() {
        let _setting = setting();
        let inside = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        inside.set_nonblocking(true).unwrap();
        let at = inside.local_addr().unwrap();
        point("rebound.example.com", vec![at]);
        point("plain-name-inside", vec![at]);
        let proxy = start(Carries::Browser, None).expect("the proxy starts");
        for on in [false, true] {
            crate::egress::allow_private(on);
            for host in ["127.0.0.1", "rebound.example.com", "plain-name-inside", "::ffff:127.0.0.1", "0.0.0.0"] {
                assert!(!connect_through(proxy, host, at.port()), "{host} (private networks {on}) is this machine");
            }
        }
        crate::egress::allow_private(false);
        assert!(inside.accept().is_err(), "nothing reached this machine's listener");
    }

    /// The browser reaches a public address; never a link-local one (where metadata services answer); and the owner's
    /// network only with Reach private networks on. An IPv6 form of an IPv4 address is judged as that address.
    #[test]
    fn the_browser_reaches_the_owners_network_only_with_their_setting() {
        let _setting = setting();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for on in [false, true] {
            crate::egress::allow_private(on);
            for never in ["169.254.169.254", "::ffff:169.254.169.254", "fe80::1", "::1", "127.8.0.1", "0.1.2.3"] {
                assert!(browser_may_reach(ip(never)).is_err(), "{never} (private networks {on})");
            }
            // The same addresses wrapped in IPv6 (compatible, NAT64, 6to4, Teredo) are judged as what they carry.
            for wrapped in ["::7f00:1", "64:ff9b::a9fe:a9fe", "2002:a9fe:a9fe::1", "2001:0:4136:e378:8000:63bf:80ff:fffe"] {
                assert!(browser_may_reach(ip(wrapped)).is_err(), "{wrapped} (private networks {on})");
            }
            // An address this machine's own interfaces hold is this machine, private or public.
            for own in if_addrs::get_if_addrs().unwrap_or_default() {
                assert!(browser_may_reach(own.ip()).is_err(), "{} is this machine (private networks {on})", own.ip());
            }
            for public in ["93.184.216.34", "2606:2800:220:1::1", "::ffff:93.184.216.34", "64:ff9b::5db8:d822"] {
                assert!(browser_may_reach(ip(public)).is_ok(), "{public}");
            }
            // A unique-local or shared address can't be told from the owner's own network by address alone: a cloud's
            // IPv6 metadata address there (fd00:ec2::254) goes with the setting, like any intranet address.
            for private in ["10.0.0.1", "192.168.1.1", "172.16.0.5", "fd00::1", "::ffff:10.0.0.1", "fd00:ec2::254", "100.100.100.200", "64:ff9b::a00:1"] {
                assert_eq!(browser_may_reach(ip(private)).is_ok(), on, "{private} (private networks {on})");
            }
        }
        crate::egress::allow_private(false);
    }

    /// An echo on an address of its own: whatever four bytes it is sent, it answers `pong`.
    fn pong_site() -> std::net::SocketAddr {
        let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = echo.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in echo.incoming() {
                let Ok(mut s) = s else { continue };
                let mut b = [0u8; 4];
                if s.read_exact(&mut b).is_ok() {
                    let _ = s.write_all(b"pong");
                }
            }
        });
        at
    }

    /// Opens a SOCKS5 CONNECT with the address bytes the caller gives (`kind` 1, 3 or 4), reads the 10-byte answer, and
    /// then says `ping` and returns what comes back: `None` where the proxy refused.
    fn ask_and_ping(proxy: u16, kind: u8, address: &[u8], port: u16) -> Option<Vec<u8>> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(&[5, 1, 0]).unwrap();
        let mut two = [0u8; 2];
        s.read_exact(&mut two).unwrap();
        let mut req = vec![5u8, 1, 0, kind];
        req.extend_from_slice(address);
        req.extend_from_slice(&port.to_be_bytes());
        s.write_all(&req).unwrap();
        let mut answer = [0u8; 10];
        s.read_exact(&mut answer).ok()?;
        if answer[1] != 0 { return None; }
        s.write_all(b"ping").unwrap();
        let mut back = Vec::new();
        let _ = s.take(4).read_to_end(&mut back);
        Some(back)
    }

    /// A tunnel carries bytes both ways, for a call and for a browser: what the client sends reaches the site and what
    /// the site answers comes back, plainly addressed and through a pinned site's upstream.
    #[test]
    fn a_tunnel_carries_bytes_both_ways() {
        let _setting = setting();
        let at = pong_site();
        let proxy = start(Carries::Calls, None).expect("the proxy starts");
        assert_eq!(ask_and_ping(proxy, 1, &[127, 0, 0, 1], at.port()).as_deref(), Some(&b"pong"[..]), "a call's tunnel");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let upstream = fake_upstream(seen.clone());
        pin_all(std::collections::BTreeMap::from([("127.0.0.1".to_string(), format!("socks5://127.0.0.1:{upstream}"))]));
        let through = ask_and_ping(proxy, 1, &[127, 0, 0, 1], at.port());
        pin_all(Default::default());
        assert_eq!(through.as_deref(), Some(&b"pong"[..]), "a pinned site's tunnel");
        assert!(!seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty(), "it went through the upstream");
    }

    /// A pinned site whose upstream doesn't carry it is refused, and the client is told so: nothing leaves by the
    /// address the owner didn't pin, and the client doesn't wait.
    #[test]
    fn a_pinned_site_whose_upstream_is_down_is_refused() {
        let _setting = setting();
        let at = pong_site();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        pin_all(std::collections::BTreeMap::from([("127.0.0.1".to_string(), format!("socks5://127.0.0.1:{closed}"))]));
        let proxy = start(Carries::Calls, None).expect("the proxy starts");
        let carried = connect_through(proxy, "127.0.0.1", at.port());
        pin_all(Default::default());
        assert!(!carried, "the upstream didn't carry it, so nothing was");
    }

    /// A client that offers no way of greeting this proxy accepts (only a login) is told no method fits, and is not
    /// carried anywhere.
    #[test]
    fn a_client_that_offers_only_a_login_is_told_no_method_fits() {
        let proxy = start(Carries::Calls, None).expect("the proxy starts");
        let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(&[5, 1, 2]).unwrap();
        let mut two = [0u8; 2];
        s.read_exact(&mut two).unwrap();
        assert_eq!(two, [5, 0xFF]);
    }

    /// A browser that asks for an address in its IPv6 form is read whole: the proxy names the address as the sixteen
    /// bytes it was given, and carries the connection to the target that name stands for.
    #[test]
    fn an_address_asked_for_in_its_ipv6_form_is_read_whole() {
        let at = pong_site();
        let host = "2001:db8::7";
        TARGETS.lock().unwrap().push((host.to_string(), at));
        let proxy = start(Carries::Browser, None).expect("the proxy starts");
        let address = "2001:db8::7".parse::<std::net::Ipv6Addr>().unwrap().octets();
        let back = ask_and_ping(proxy, 4, &address, 443);
        TARGETS.lock().unwrap().retain(|(h, _)| h != host);
        assert_eq!(back.as_deref(), Some(&b"pong"[..]));
    }

    /// A write the site doesn't take ends the copy with that error, rather than going on reading what the page sends.
    #[test]
    fn a_copy_ends_when_the_site_takes_no_more() {
        use tokio::io::AsyncWriteExt;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (mut page, mut page_end) = tokio::io::duplex(1024);
            let (mut site_end, site) = tokio::io::duplex(1024);
            drop(site);
            page.write_all(b"data").await.unwrap();
            let ended = tokio::time::timeout(Duration::from_secs(5), forward(&mut page_end, &mut site_end, None, "gone.invalid", 0)).await.expect("the copy ended, not waited on the page");
            assert!(ended.is_err(), "{ended:?}");
        });
    }

    /// Releasing a site browser's proxy listener closes its listening socket and cancels active tunnels on it so
    /// neither the listener FD nor lingering client/target FDs survive browser shutdown.
    #[test]
    fn releasing_a_site_proxy_closes_its_listener_and_cancels_active_tunnels() {
        let label = "release-site-proxy.invalid";
        let host = "release-target.invalid".to_string();
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = target.local_addr().unwrap();
        let (target_ready_tx, target_ready_rx) = std::sync::mpsc::channel();
        let target_done = std::thread::spawn(move || {
            let (mut s, _) = target.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut got = [0u8; 4];
            s.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"ping");
            let _ = target_ready_tx.send(());
            let mut tail = Vec::new();
            let _ = s.read_to_end(&mut tail);
            tail
        });
        TARGETS.lock().unwrap().push((host.clone(), addr));

        let switches = super::switches_for(label).expect("site proxy starts");
        let port: u16 = switches[0]
            .strip_prefix("--proxy-server=socks5://127.0.0.1:")
            .expect("socks5 switch")
            .parse()
            .expect("numeric port");

        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to site proxy");
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        client.write_all(&[5, 1, 0]).unwrap();
        let mut greeting = [0u8; 2];
        client.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [5, 0]);
        let mut req = vec![5u8, 1, 0, 3, host.len() as u8];
        req.extend_from_slice(host.as_bytes());
        req.extend_from_slice(&443u16.to_be_bytes());
        client.write_all(&req).unwrap();
        let mut answer = [0u8; 10];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(answer[1], 0, "tunnel opened");
        client.write_all(b"ping").unwrap();
        target_ready_rx.recv_timeout(Duration::from_secs(5)).expect("target received ping");

        super::release(label);

        let mut buf = [0u8; 16];
        let closed = match client.read(&mut buf) {
            Ok(0) => true,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionAborted) => true,
            other => panic!("active tunnel should close after release, got {other:?}"),
        };
        assert!(closed);
        assert!(target_done.join().unwrap().is_empty(), "target side also closed without trailing data");

        let mut refused = false;
        for _ in 0..40 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                refused = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(refused, "released listener on port {port} should stop accepting connections");

        let restarted = super::switches_for(label).expect("site proxy restarts after release");
        assert!(restarted[0].starts_with("--proxy-server=socks5://127.0.0.1:"));
        super::release(label);
        TARGETS.lock().unwrap().retain(|(h, _)| *h != host);
    }

    /// A reader that stays pending forever while every write fails immediately (simulates a dropped client socket
    /// whose read half hasn't delivered EOF yet).
    struct BrokenWrite;

    impl tokio::io::AsyncRead for BrokenWrite {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }
    }

    impl tokio::io::AsyncWrite for BrokenWrite {
        fn poll_write(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>, _buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "client gone")))
        }

        fn poll_flush(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// A tunnel whose remote side closes its write half while the peer stays open closes once `half_close` elapses
    /// instead of hanging forever in FIN_WAIT_2 / CLOSE_WAIT, and a downstream write error tears down both halves
    /// immediately rather than waiting on `up`.
    #[test]
    fn half_closed_or_errored_proxy_tunnel_closes_promptly_without_leaking() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            // 1. Browser tunnel: server sends a reply and half-closes while client holds its write half open.
            let (mut page, page_end) = tokio::io::duplex(1024);
            let (site_end, mut site) = tokio::io::duplex(1024);
            let seen = crate::hold::browser_authorized(None, "half-close.invalid").unwrap();
            let carried = tokio::spawn(carry_while_allowed_with(
                page_end,
                site_end,
                None,
                "half-close.invalid".to_string(),
                crate::hold::watch(),
                seen,
                Duration::from_millis(80),
                Duration::from_secs(5),
            ));
            site.write_all(b"done").await.unwrap();
            site.shutdown().await.unwrap();
            let mut got = Vec::new();
            page.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, b"done", "browser still receives the full reply and EOF");
            tokio::time::timeout(Duration::from_secs(1), carried)
                .await
                .expect("half-closed browser tunnel closed promptly")
                .unwrap();

            // 2. Browser tunnel: downstream write error tears down immediately even while `up` stays pending.
            let (site_end, mut site) = tokio::io::duplex(1024);
            let carried = tokio::spawn(carry_while_allowed_with(
                BrokenWrite,
                site_end,
                None,
                "down-error.invalid".to_string(),
                crate::hold::watch(),
                seen,
                Duration::from_secs(5),
                Duration::from_secs(5),
            ));
            site.write_all(b"boom").await.unwrap();
            tokio::time::timeout(Duration::from_millis(500), carried)
                .await
                .expect("downstream error tore down tunnel immediately")
                .unwrap();

            // 3. Pinned-calls tunnel (`carry_plain_with`): half-close also closes promptly.
            let (mut caller, caller_end) = tokio::io::duplex(1024);
            let (site_end, mut site) = tokio::io::duplex(1024);
            let carried = tokio::spawn(carry_plain_with(caller_end, site_end, Duration::from_millis(80), Duration::from_secs(5)));
            site.write_all(b"ok").await.unwrap();
            site.shutdown().await.unwrap();
            let mut got = Vec::new();
            caller.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, b"ok");
            tokio::time::timeout(Duration::from_secs(1), carried)
                .await
                .expect("half-closed plain tunnel closed promptly")
                .unwrap();
        });
    }

    /// Active traffic refreshes a tunnel's idle timer, and once silent past `idle_limit` both browser and plain
    /// tunnels reap themselves so silent keep-alive connections cannot pile up forever.
    #[test]
    fn idle_proxy_tunnel_reaps_after_idle_limit() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (mut page, page_end) = tokio::io::duplex(1024);
            let (site_end, mut site) = tokio::io::duplex(1024);
            let seen = crate::hold::browser_authorized(None, "idle-reap.invalid").unwrap();
            let carried = tokio::spawn(carry_while_allowed_with(
                page_end,
                site_end,
                None,
                "idle-reap.invalid".to_string(),
                crate::hold::watch(),
                seen,
                Duration::from_secs(5),
                Duration::from_millis(120),
            ));
            // Keep traffic moving past the first 120 ms window so activity visibly resets the idle timer.
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_millis(60)).await;
                page.write_all(b"a").await.unwrap();
                let mut b = [0u8; 1];
                site.read_exact(&mut b).await.unwrap();
                assert_eq!(&b, b"a");
            }
            assert!(!carried.is_finished(), "active traffic keeps tunnel alive past initial idle window");
            tokio::time::timeout(Duration::from_secs(1), carried)
                .await
                .expect("silent browser tunnel reaped after idle limit")
                .unwrap();

            let (_caller, caller_end) = tokio::io::duplex(1024);
            let (site_end, _site) = tokio::io::duplex(1024);
            let plain = tokio::spawn(carry_plain_with(caller_end, site_end, Duration::from_secs(5), Duration::from_millis(80)));
            tokio::time::timeout(Duration::from_secs(1), plain)
                .await
                .expect("silent plain tunnel reaped after idle limit")
                .unwrap();
        });
    }
}

#[cfg(test)]
#[path = "proxy_cov_tests.rs"]
mod proxy_cov_tests;
