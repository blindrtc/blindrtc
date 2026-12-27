//! The network around the relay and the SFU. One task owns the relay and takes
//! every connection's messages from one channel, so a room's messages have one
//! order without a lock. Another owns the SFU and its UDP socket, so media
//! never waits behind messages, nor messages behind media.

use crate::relay::{Config, ConnectionId, Output, Relay};
use crate::sfu::{self, Sfu};
use crate::stun;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use blindrtc_wire::{MAX_MESSAGE_BYTES, PeerId, RoomId, ServerMessage, encode};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, interval, interval_at, sleep_until};

/// A ping, for the server to hear whether the client is there, and an `alive`,
/// as a browser does not tell its page of pings.
const PING_EVERY: Duration = Duration::from_secs(10);
const SILENT_FOR: Duration = Duration::from_secs(60);
/// Bytes waiting for a connection. One that falls this far behind is closed
/// rather than let the server's memory grow. Twice what a room keeps for who
/// comes back, which arrives all at once.
const QUEUE_BYTES: usize = 8 << 20;
/// How exactly the relay keeps time.
const RELAY_TICK: Duration = Duration::from_secs(1);
/// After closing for a message too big, how long to keep the socket. Dropped
/// at once with the rest of that message unread, it resets the connection, and
/// the client may never see why it was closed.
const LINGER: Duration = Duration::from_secs(1);
/// Larger than any datagram WebRTC sends.
const DATAGRAM_BYTES: usize = 2048;

enum ToRelay {
    Open(ConnectionId, Outbox),
    Message(ConnectionId, Bytes),
    Closed(ConnectionId),
    Lost(ConnectionId),
    FromSfu(ConnectionId, ServerMessage),
    IsOpen(RoomId, oneshot::Sender<bool>),
}

enum ToMedia {
    Offer {
        id: ConnectionId,
        room: RoomId,
        peer: PeerId,
        sdp: String,
    },
    Gone(ConnectionId),
}

enum ToConnection {
    Message(Vec<u8>),
    Close(Option<CloseFrame>),
}

struct Outbox {
    sender: mpsc::UnboundedSender<ToConnection>,
    waiting: Arc<AtomicUsize>,
}

impl Outbox {
    /// False if the connection is too far behind. One that is gone is not: it
    /// says itself whether it left or was lost.
    fn send(&self, message: Vec<u8>) -> bool {
        let bytes = message.len();
        // Counted before it is sent: the connection subtracts it on arrival.
        let waiting = self.waiting.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let _ = self.sender.send(ToConnection::Message(message));
        waiting <= QUEUE_BYTES
    }
}

#[derive(Clone)]
struct Shared {
    relay: mpsc::UnboundedSender<ToRelay>,
    next_id: Arc<AtomicU64>,
}

/// `media` is the UDP socket of the SFU and of STUN. `address` is where members
/// reach it, and the candidate the SFU lists.
pub async fn serve(
    listener: TcpListener,
    media: UdpSocket,
    address: SocketAddr,
    config: Config,
) -> std::io::Result<()> {
    let (relay, inbox) = mpsc::unbounded_channel();
    let (to_media, media_inbox) = mpsc::unbounded_channel();
    tokio::spawn(run_media(media, address, media_inbox, relay.clone()));
    tokio::spawn(run_relay(Relay::new(config), inbox, to_media));
    let shared = Shared {
        relay,
        next_id: Arc::new(AtomicU64::new(0)),
    };
    let app = Router::new()
        .route("/", get(upgrade))
        .route("/room", get(room))
        .with_state(shared);
    axum::serve(listener, app).await
}

async fn upgrade(upgrade: WebSocketUpgrade, State(shared): State<Shared>) -> Response {
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection(socket, shared))
}

/// SPEC.md §4.3
async fn room(headers: HeaderMap, State(shared): State<Shared>) -> StatusCode {
    match is_open(&headers, &shared).await {
        Some(true) => StatusCode::NO_CONTENT,
        _ => StatusCode::NOT_FOUND,
    }
}

async fn is_open(headers: &HeaderMap, shared: &Shared) -> Option<bool> {
    let id = headers.get("room-id")?.to_str().ok()?;
    let id = u128::from_str_radix(id, 16).ok()?.to_be_bytes();
    let (answer, answered) = oneshot::channel();
    shared.relay.send(ToRelay::IsOpen(id, answer)).ok()?;
    answered.await.ok()
}

async fn run_relay(
    mut relay: Relay,
    mut inbox: mpsc::UnboundedReceiver<ToRelay>,
    media: mpsc::UnboundedSender<ToMedia>,
) {
    let mut connections: HashMap<ConnectionId, Outbox> = HashMap::new();
    let start = Instant::now();
    let mut tick = interval(RELAY_TICK);
    loop {
        let event = tokio::select! {
            event = inbox.recv() => event,
            _ = tick.tick() => {
                relay.advance(start.elapsed().as_millis() as u64);
                continue;
            }
        };
        let Some(event) = event else { return };
        let mut outputs = match event {
            ToRelay::Open(id, outbox) => {
                connections.insert(id, outbox);
                relay.open(id);
                Vec::new()
            }
            ToRelay::Message(id, bytes) => relay.receive(id, &bytes),
            ToRelay::Closed(id) => {
                connections.remove(&id);
                relay.close(id)
            }
            ToRelay::Lost(id) => {
                connections.remove(&id);
                relay.lose(id)
            }
            ToRelay::FromSfu(id, message) => vec![Output::Send(id, message)],
            ToRelay::IsOpen(room, answer) => {
                let _ = answer.send(relay.is_open(&room));
                Vec::new()
            }
        };
        while !outputs.is_empty() {
            let mut lagging = Vec::new();
            for output in outputs {
                match output {
                    Output::Send(id, message) => {
                        let Some(outbox) = connections.get(&id) else {
                            continue;
                        };
                        if !outbox.send(encode(&message)) {
                            connections.remove(&id);
                            lagging.push(id);
                        }
                    }
                    Output::Close(id) => {
                        if let Some(outbox) = connections.remove(&id) {
                            let _ = outbox.sender.send(ToConnection::Close(None));
                        }
                    }
                    Output::TooLarge(id) => {
                        if let Some(outbox) = connections.remove(&id) {
                            let _ = outbox.sender.send(ToConnection::Close(Some(too_large())));
                        }
                    }
                    Output::SfuOffer {
                        id,
                        room,
                        peer,
                        sdp,
                    } => {
                        let _ = media.send(ToMedia::Offer {
                            id,
                            room,
                            peer,
                            sdp,
                        });
                    }
                    Output::SfuGone(id) => {
                        let _ = media.send(ToMedia::Gone(id));
                    }
                }
            }
            outputs = lagging.into_iter().flat_map(|id| relay.lose(id)).collect();
        }
    }
}

async fn run_media(
    socket: UdpSocket,
    address: SocketAddr,
    mut inbox: mpsc::UnboundedReceiver<ToMedia>,
    relay: mpsc::UnboundedSender<ToRelay>,
) {
    let mut sfu = Sfu::new(address);
    let mut buffer = vec![0; DATAGRAM_BYTES];
    loop {
        let wake = sfu.next_wake().map(Instant::from_std);
        let outputs = tokio::select! {
            received = socket.recv_from(&mut buffer) => match received {
                Ok((length, source)) => match stun::answer(&buffer[..length], source) {
                    Some(contents) => vec![sfu::Output::Transmit { destination: source, contents }],
                    None => sfu.receive(source, &buffer[..length], std::time::Instant::now()),
                },
                Err(_) => Vec::new(),
            },
            command = inbox.recv() => match command {
                Some(ToMedia::Offer { id, room, peer, sdp }) => {
                    sfu.offer(id, room, peer, &sdp, std::time::Instant::now())
                }
                Some(ToMedia::Gone(id)) => {
                    sfu.gone(id);
                    Vec::new()
                }
                None => return,
            },
            _ = async {
                match wake {
                    Some(wake) => sleep_until(wake).await,
                    None => std::future::pending().await,
                }
            } => sfu.tick(std::time::Instant::now()),
        };
        for output in outputs {
            match output {
                sfu::Output::Send(id, message) => {
                    let _ = relay.send(ToRelay::FromSfu(id, message));
                }
                sfu::Output::Transmit {
                    destination,
                    contents,
                } => {
                    // Awaiting every send yields to tokio so often that the
                    // receive buffer overflows and the kernel drops media.
                    if let Err(error) = socket.try_send_to(&contents, destination)
                        && error.kind() == ErrorKind::WouldBlock
                    {
                        let _ = socket.send_to(&contents, destination).await;
                    }
                }
            }
        }
    }
}

async fn connection(socket: WebSocket, shared: Shared) {
    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let (sender, mut outbox) = mpsc::unbounded_channel();
    let waiting = Arc::new(AtomicUsize::new(0));
    let to_this = Outbox {
        sender,
        waiting: waiting.clone(),
    };
    if shared.relay.send(ToRelay::Open(id, to_this)).is_err() {
        return;
    }
    let (mut write, mut read) = socket.split();
    let mut ping = interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let alive = Bytes::from(encode(&ServerMessage::Alive));
    let mut heard = Instant::now();
    // A network that failed, unlike a client that left, says nothing.
    let mut closed = false;
    loop {
        tokio::select! {
            received = read.next() => match received {
                Some(Ok(message)) => {
                    heard = Instant::now();
                    match message {
                        Message::Binary(bytes) => {
                            let _ = shared.relay.send(ToRelay::Message(id, bytes));
                        }
                        Message::Close(_) => {
                            closed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                Some(Err(error)) => {
                    if too_big(error) {
                        // It would only send the same again.
                        closed = true;
                        let _ = write.send(Message::Close(Some(too_large()))).await;
                        tokio::time::sleep(LINGER).await;
                    }
                    break;
                }
                None => break,
            },
            outgoing = outbox.recv() => match outgoing {
                Some(ToConnection::Message(message)) => {
                    waiting.fetch_sub(message.len(), Ordering::Relaxed);
                    if write.send(Message::Binary(message.into())).await.is_err() {
                        break;
                    }
                }
                Some(ToConnection::Close(frame)) => {
                    let _ = write.send(Message::Close(frame)).await;
                    break;
                }
                None => break,
            },
            _ = ping.tick() => {
                if heard.elapsed() > SILENT_FOR {
                    break;
                }
                let ping = Message::Ping(Bytes::new());
                if write.send(ping).await.is_err()
                    || write.send(Message::Binary(alive.clone())).await.is_err()
                {
                    break;
                }
            }
        }
    }
    let _ = shared.relay.send(if closed {
        ToRelay::Closed(id)
    } else {
        ToRelay::Lost(id)
    });
}

fn too_large() -> CloseFrame {
    CloseFrame {
        code: close_code::SIZE,
        reason: "".into(),
    }
}

fn too_big(error: axum::Error) -> bool {
    matches!(
        error.into_inner().downcast_ref::<tungstenite::Error>(),
        Some(tungstenite::Error::Capacity(_))
    )
}
