//! `/unbrowse/owner/1`: one owner's nodes hand each other the routes they learned, free (owner sync). A node the owner
//! runs to walk and learn (a machine left on) keeps what it learns; the owner's other nodes ask it for those routes over
//! the peer network and call them, with no walk of their own.
//!
//! This crate carries the ask and the answer as opaque bytes, as it carries bodies: the node reads them. The node
//! answers only a node its owner's wallet linked (the ask carries that link and a signature by the asking node's own
//! key over the peer it asks from), and an answer carries the same proof the other way, so each end checks the other is
//! the same owner's. No payment, voucher or listing is ever part of it.
//!
//! - `Owner`: what answers the asks a node takes (`Config::owner`). A node that doesn't take them refuses each one.
//! - On the wire: an ask is its bytes; an answer is one byte, 0 for an answer and 1 for a refusal, then the answer or
//!   the reason to the end. Each side reads at most one byte past its bound.
//! - The per-peer rate a node takes asks at, and how many it answers at once: one past either is refused at once.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::prelude::*;
use libp2p::request_response::{self, OutboundRequestId, ResponseChannel};
use libp2p::{PeerId, StreamProtocol};
use tokio::sync::oneshot;

use crate::body::read_bounded;
use crate::budget::{PerPeer, Rate};

pub const OWNER_PROTOCOL: &str = "/unbrowse/owner/1";
/// One ask: a link, a signature and what is wanted, a few kilobytes.
pub const MAX_OWNER_ASK_BYTES: usize = 16 * 1024;
/// One answer: a route's whole record, its page's code included, or a list of every route a node keeps.
pub const MAX_OWNER_ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// A refusal's reason, cut to this.
pub const MAX_OWNER_REASON_BYTES: usize = 512;
/// How long an asker waits for an answer. The node gives its own store a little less, so a slow store is a refusal.
pub const OWNER_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_secs(25);
/// Asks a node answers at once, from every peer together.
pub(crate) const MAX_ANSWERING: usize = 8;
/// How often one peer may ask: a pull is a list and then one ask a route, so a burst of a few hundred passes.
pub(crate) const OWNER_RATE: Rate = Rate { burst: 512.0, per_second: 8.0, peers: 64 };

/// What answers the owner asks a node takes. `from` is the peer that asked, as the connection authenticated it.
pub trait Owner: Send + Sync + 'static {
    fn answer(&self, from: PeerId, ask: Vec<u8>) -> BoxFuture<'static, Result<Vec<u8>, String>>;
}

/// The node's `Owner`, if it takes owner asks at all (`Config::owner`).
#[derive(Clone, Default)]
pub struct OwnerDoor(pub Option<Arc<dyn Owner>>);

impl std::fmt::Debug for OwnerDoor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "OwnerDoor(open)" } else { "OwnerDoor(none)" })
    }
}

/// One answer on the wire: the bytes, or the reason the node wouldn't give them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerAnswer {
    Ok(Vec<u8>),
    Refused(String),
}

impl OwnerAnswer {
    /// A refusal, its reason cut to `MAX_OWNER_REASON_BYTES` on a character boundary.
    pub fn refused(reason: impl Into<String>) -> OwnerAnswer {
        let mut reason = reason.into();
        if reason.len() > MAX_OWNER_REASON_BYTES {
            let mut end = MAX_OWNER_REASON_BYTES;
            while !reason.is_char_boundary(end) {
                end -= 1;
            }
            reason.truncate(end);
        }
        OwnerAnswer::Refused(reason)
    }

    /// What the node sends for what it made. An answer past the bound is never sent: it is refused, said so.
    pub fn of(made: Result<Vec<u8>, String>) -> OwnerAnswer {
        match made {
            Ok(b) if b.len() + 1 > MAX_OWNER_ANSWER_BYTES => OwnerAnswer::refused(format!("the answer is larger than {MAX_OWNER_ANSWER_BYTES} bytes")),
            Ok(b) => OwnerAnswer::Ok(b),
            Err(why) => OwnerAnswer::refused(why),
        }
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

pub(crate) fn encode_answer(a: &OwnerAnswer) -> Vec<u8> {
    match a {
        OwnerAnswer::Ok(b) => [&[0u8][..], b].concat(),
        OwnerAnswer::Refused(r) => [&[1u8][..], r.as_bytes()].concat(),
    }
}

pub(crate) fn decode_answer(bytes: &[u8]) -> io::Result<OwnerAnswer> {
    match bytes.split_first() {
        Some((0, b)) => Ok(OwnerAnswer::Ok(b.to_vec())),
        Some((1, r)) => Ok(OwnerAnswer::refused(String::from_utf8_lossy(r).into_owned())),
        _ => Err(bad("an answer that isn't one")),
    }
}

#[derive(Clone, Default)]
pub struct OwnerCodec;

impl request_response::Codec for OwnerCodec {
    type Protocol = StreamProtocol;
    type Request = Vec<u8>;
    type Response = OwnerAnswer;

    async fn read_request<T: AsyncRead + Unpin + Send>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<Vec<u8>> {
        read_bounded(io, MAX_OWNER_ASK_BYTES).await
    }

    async fn read_response<T: AsyncRead + Unpin + Send>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<OwnerAnswer> {
        decode_answer(&read_bounded(io, MAX_OWNER_ANSWER_BYTES).await?)
    }

    async fn write_request<T: AsyncWrite + Unpin + Send>(&mut self, _: &StreamProtocol, io: &mut T, ask: Vec<u8>) -> io::Result<()> {
        if ask.len() > MAX_OWNER_ASK_BYTES {
            return Err(bad("an ask past the bound"));
        }
        io.write_all(&ask).await?;
        io.close().await
    }

    async fn write_response<T: AsyncWrite + Unpin + Send>(&mut self, _: &StreamProtocol, io: &mut T, answer: OwnerAnswer) -> io::Result<()> {
        io.write_all(&encode_answer(&answer)).await?;
        io.close().await
    }
}

pub(crate) type Asking = oneshot::Sender<Result<OwnerAnswer, request_response::OutboundFailure>>;

/// The swarm's side of the protocol: asks this node sent and waits on, those it is answering, and how often each peer
/// may ask.
pub(crate) struct Desk {
    pub(crate) asking: std::collections::HashMap<OutboundRequestId, Asking>,
    answering: usize,
    rate: PerPeer,
}

impl Desk {
    pub(crate) fn new() -> Desk {
        Desk { asking: Default::default(), answering: 0, rate: PerPeer::new(OWNER_RATE) }
    }

    pub(crate) fn answered(&mut self) {
        self.answering = self.answering.saturating_sub(1);
    }
}

/// An ask being answered: however the node's answer ends, an answer goes out and its place is given back.
struct Answering<F: FnOnce(ResponseChannel<OwnerAnswer>, OwnerAnswer)>(Option<(F, ResponseChannel<OwnerAnswer>)>);

impl<F: FnOnce(ResponseChannel<OwnerAnswer>, OwnerAnswer)> Answering<F> {
    fn answer(mut self, answer: OwnerAnswer) {
        if let Some((tell, channel)) = self.0.take() {
            tell(channel, answer);
        }
    }
}

impl<F: FnOnce(ResponseChannel<OwnerAnswer>, OwnerAnswer)> Drop for Answering<F> {
    fn drop(&mut self) {
        if let Some((tell, channel)) = self.0.take() {
            tell(channel, OwnerAnswer::refused("the node failed answering"));
        }
    }
}

/// Why an ask would be refused before the node reads it, if it would.
pub(crate) fn turned_away(desk: &mut Desk, door: &OwnerDoor, peer: PeerId, now: std::time::Instant) -> Option<OwnerAnswer> {
    if door.0.is_none() {
        return Some(OwnerAnswer::refused("this node takes no owner asks"));
    }
    if !desk.rate.take(peer, now) {
        return Some(OwnerAnswer::refused("too many asks from this peer; ask again shortly"));
    }
    if desk.answering >= MAX_ANSWERING {
        return Some(OwnerAnswer::refused("too many asks at once; ask again shortly"));
    }
    None
}

/// One event of the protocol: an ask is answered by `door` off the swarm's loop, its answer going back through `answer`.
pub(crate) fn event(
    behaviour: &mut request_response::Behaviour<OwnerCodec>,
    desk: &mut Desk,
    door: &OwnerDoor,
    answer: impl FnOnce(ResponseChannel<OwnerAnswer>, OwnerAnswer) + Send + 'static,
    e: request_response::Event<Vec<u8>, OwnerAnswer>,
) {
    match e {
        request_response::Event::Message { peer, message: request_response::Message::Request { request, channel, .. }, .. } => {
            if let Some(refusal) = turned_away(desk, door, peer, std::time::Instant::now()) {
                let _ = behaviour.send_response(channel, refusal);
                return;
            }
            let Some(owner) = door.0.clone() else { return };
            desk.answering += 1;
            let answering = Answering(Some((answer, channel)));
            tokio::spawn(async move {
                let a = tokio::time::timeout(ANSWER_TIMEOUT, owner.answer(peer, request)).await.unwrap_or_else(|_| Err("the node didn't answer in time".into()));
                answering.answer(OwnerAnswer::of(a));
            });
        }
        request_response::Event::Message { message: request_response::Message::Response { request_id, response }, .. } => {
            if let Some(reply) = desk.asking.remove(&request_id) {
                let _ = reply.send(Ok(response));
            }
        }
        request_response::Event::OutboundFailure { request_id, error, .. } => {
            if let Some(reply) = desk.asking.remove(&request_id) {
                let _ = reply.send(Err(error));
            }
        }
        _ => {}
    }
}

pub(crate) fn behaviour(protocols: Vec<(StreamProtocol, request_response::ProtocolSupport)>) -> request_response::Behaviour<OwnerCodec> {
    request_response::Behaviour::with_codec(OwnerCodec, protocols, request_response::Config::default().with_request_timeout(OWNER_TIMEOUT).with_max_concurrent_streams(MAX_ANSWERING))
}

#[cfg(test)]
mod tests {
    use super::*;
    use libp2p::request_response::Codec as _;

    fn proto() -> StreamProtocol {
        StreamProtocol::new(OWNER_PROTOCOL)
    }

    #[tokio::test]
    async fn an_ask_and_its_answers_cross_the_wire_unchanged() {
        let ask = br#"{"want":"list"}"#.to_vec();
        let mut wire = Vec::new();
        OwnerCodec.write_request(&proto(), &mut futures::io::Cursor::new(&mut wire), ask.clone()).await.unwrap();
        assert_eq!(OwnerCodec.read_request(&proto(), &mut &wire[..]).await.unwrap(), ask);
        for answer in [OwnerAnswer::Ok(b"{}".to_vec()), OwnerAnswer::Ok(vec![]), OwnerAnswer::refused("not the same owner")] {
            let mut wire = Vec::new();
            OwnerCodec.write_response(&proto(), &mut futures::io::Cursor::new(&mut wire), answer.clone()).await.unwrap();
            assert_eq!(OwnerCodec.read_response(&proto(), &mut &wire[..]).await.unwrap(), answer);
        }
    }

    #[tokio::test]
    async fn an_ask_past_the_bound_is_never_sent_or_read() {
        let long = vec![b'x'; MAX_OWNER_ASK_BYTES + 1];
        let mut wire = Vec::new();
        assert!(OwnerCodec.write_request(&proto(), &mut futures::io::Cursor::new(&mut wire), long.clone()).await.is_err());
        assert!(OwnerCodec.read_request(&proto(), &mut &long[..]).await.is_err());
        assert!(matches!(OwnerAnswer::of(Ok(vec![0; MAX_OWNER_ANSWER_BYTES])), OwnerAnswer::Refused(_)));
    }

    #[test]
    fn a_node_with_no_door_or_a_peer_past_its_rate_is_refused_at_once() {
        let now = std::time::Instant::now();
        let peer = PeerId::random();
        let mut desk = Desk::new();
        assert!(turned_away(&mut desk, &OwnerDoor(None), peer, now).is_some());
        struct No;
        impl Owner for No {
            fn answer(&self, _: PeerId, _: Vec<u8>) -> BoxFuture<'static, Result<Vec<u8>, String>> {
                Box::pin(async { Err("no".into()) })
            }
        }
        let door = OwnerDoor(Some(Arc::new(No)));
        let mut taken = 0;
        while turned_away(&mut desk, &door, peer, now).is_none() {
            taken += 1;
            assert!(taken <= 1000, "the rate never ran out");
        }
        assert_eq!(taken, OWNER_RATE.burst as usize);
    }
}
