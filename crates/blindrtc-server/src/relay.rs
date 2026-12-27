//! SPEC.md §4.3: rooms, their connections and one order of messages per room.
//!
//! No I/O: the caller passes in what each connection sends and carries out the
//! outputs. Ping, timeouts and the message size are the network layer's.

use blindrtc_wire::{
    ClientMessage, ErrorCode, IceServer, Mode, PeerId, RoomId, ServerMessage, Token, VERSION,
    decode, is_too_large,
};
use std::collections::{HashMap, VecDeque};

/// Members a p2p room holds (SPEC.md §4.6).
const P2P_MEMBERS: usize = 4;
/// Connections a room accepts beyond its members: applicants and reconnects.
const SPARE_CONNECTIONS: usize = 4;
/// How long the place of a lost connection waits for it to come back. After
/// this its members remove it (SPEC.md §4.5).
const HOLD_MS: u64 = 60_000;
/// A connection is found silent only after a minute, and then held for one.
const KEEP_MS: u64 = 120_000;
const KEEP_BYTES_PER_ROOM: usize = 4 << 20;

pub type ConnectionId = u64;

#[derive(Clone, Debug)]
pub struct Config {
    pub ice_servers: Vec<IceServer>,
    /// What opening a room takes (SPEC.md §4.3). Empty lets everyone.
    pub create_password: String,
    /// At most 100 (SPEC.md §4.3).
    pub sfu_members: usize,
    /// How much ciphertext all rooms together keep for connections that come
    /// back. With 0 the server keeps none.
    pub replay_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ice_servers: Vec::new(),
            create_password: String::new(),
            sfu_members: 100,
            replay_bytes: 256 << 20,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Output {
    Send(ConnectionId, ServerMessage),
    Close(ConnectionId),
    /// Close it for a message over its limit (SPEC.md §4.3).
    TooLarge(ConnectionId),
    /// For the SFU (SPEC.md §3.6), which answers on its own.
    SfuOffer {
        id: ConnectionId,
        room: RoomId,
        peer: PeerId,
        sdp: String,
    },
    /// A connection of an SFU room left; the SFU drops its media.
    SfuGone(ConnectionId),
}

pub struct Relay {
    config: Config,
    connections: HashMap<ConnectionId, Connection>,
    rooms: HashMap<RoomId, Room>,
    now: u64,
    /// The size of `recent` in all rooms.
    kept_bytes: usize,
}

#[derive(Clone, Copy)]
enum Connection {
    New,
    Ready,
    In {
        room: RoomId,
        peer: PeerId,
        token: Token,
    },
}

struct Room {
    mode: Mode,
    connections: Vec<ConnectionId>,
    places: Vec<Place>,
    next_seq: u64,
    /// The latest messages, for who comes back.
    recent: VecDeque<Kept>,
    recent_bytes: usize,
}

/// Of a connection that was lost and may go on.
struct Place {
    peer: PeerId,
    token: Token,
    until: u64,
}

struct Kept {
    seq: u64,
    at: u64,
    from: PeerId,
    to: Option<PeerId>,
    data: Vec<u8>,
}

impl Relay {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            connections: HashMap::new(),
            rooms: HashMap::new(),
            now: 0,
            kept_bytes: 0,
        }
    }

    pub fn open(&mut self, id: ConnectionId) {
        self.connections.insert(id, Connection::New);
    }

    /// Bytes that are not a client message are ignored (SPEC.md §1.2,
    /// principle 5).
    pub fn receive(&mut self, id: ConnectionId, bytes: &[u8]) -> Vec<Output> {
        let mut out = Vec::new();
        if let Some(message) = decode(bytes) {
            self.handle(id, message, &mut out);
        }
        out
    }

    /// The client closed the connection.
    pub fn close(&mut self, id: ConnectionId) -> Vec<Output> {
        let mut out = Vec::new();
        self.leave(id, None, &mut out);
        out
    }

    /// The connection dropped without a close: its client may come back.
    pub fn lose(&mut self, id: ConnectionId) -> Vec<Output> {
        let mut out = Vec::new();
        self.leave(id, Some(self.now + HOLD_MS), &mut out);
        out
    }

    /// To be called about every second, with a clock in milliseconds.
    pub fn advance(&mut self, now: u64) {
        self.now = now;
        let kept_bytes = &mut self.kept_bytes;
        self.rooms.retain(|_, room| {
            room.places.retain(|place| now < place.until);
            while let Some(oldest) = room.recent.front()
                && oldest.at + KEEP_MS <= now
            {
                *kept_bytes -= room.forget_oldest();
            }
            let empty = room.is_empty();
            if empty {
                *kept_bytes -= room.recent_bytes;
            }
            !empty
        });
    }

    pub fn rooms(&self) -> usize {
        self.rooms.len()
    }

    pub fn is_open(&self, room: &RoomId) -> bool {
        self.rooms.contains_key(room)
    }

    /// Takes as long however much of `password` is right.
    fn may_open_rooms(&self, password: &str) -> bool {
        let right = self.config.create_password.as_bytes();
        let password = password.as_bytes();
        right.is_empty()
            || right.len() == password.len()
                && right
                    .iter()
                    .zip(password)
                    .fold(0, |all, (a, b)| all | (a ^ b))
                    == 0
    }

    fn handle(&mut self, id: ConnectionId, message: ClientMessage, out: &mut Vec<Output>) {
        let Some(connection) = self.connections.get(&id).copied() else {
            return;
        };
        match (connection, message) {
            (Connection::New, ClientMessage::Hello { v }) if v == VERSION => {
                self.connections.insert(id, Connection::Ready);
                out.push(Output::Send(
                    id,
                    ServerMessage::Ready {
                        ice_servers: self.config.ice_servers.clone(),
                    },
                ));
            }
            (Connection::New, ClientMessage::Hello { .. }) => {
                error(id, ErrorCode::Unsupported, out);
            }
            (
                Connection::Ready,
                ClientMessage::Create {
                    room,
                    mode,
                    password,
                },
            ) => {
                if !self.may_open_rooms(&password) {
                    return error(id, ErrorCode::Denied, out);
                }
                if self.rooms.contains_key(&room) {
                    return error(id, ErrorCode::Exists, out);
                }
                self.rooms.insert(
                    room,
                    Room {
                        mode,
                        connections: Vec::new(),
                        places: Vec::new(),
                        next_seq: 0,
                        recent: VecDeque::new(),
                        recent_bytes: 0,
                    },
                );
                self.enter(id, room, random(), random(), None, out);
            }
            (
                Connection::Ready,
                ClientMessage::Join {
                    room,
                    mode,
                    replaces,
                    after,
                },
            ) => {
                let Some(existing) = self.rooms.get(&room) else {
                    return error(id, ErrorCode::NoRoom, out);
                };
                if existing.mode != mode {
                    return error(id, ErrorCode::Mismatch, out);
                }
                if let Some(place) = replaces.and_then(|token| self.take_place(room, token, out)) {
                    let missed = after.and_then(|after| self.rooms[&room].since(after, &place));
                    if let Some(missed) = missed {
                        let count = missed.len() as u64;
                        self.enter(id, room, place.peer, place.token, Some(count), out);
                        out.extend(missed.into_iter().map(|message| Output::Send(id, message)));
                        return;
                    }
                    self.forget_if_empty(room);
                }
                let Some(existing) = self.rooms.get(&room) else {
                    return error(id, ErrorCode::NoRoom, out);
                };
                if existing.connections.len() + existing.places.len() >= self.capacity(mode) {
                    return error(id, ErrorCode::Full, out);
                }
                self.enter(id, room, random(), random(), None, out);
            }
            (Connection::In { .. }, ClientMessage::Send { data, .. }) if is_too_large(&data) => {
                self.leave(id, None, out);
                out.push(Output::TooLarge(id));
            }
            (Connection::In { room, peer, .. }, ClientMessage::Send { data, to }) => {
                let room = self
                    .rooms
                    .get_mut(&room)
                    .expect("a connection's room exists");
                let kept = Kept {
                    seq: room.next_seq,
                    at: self.now,
                    from: peer,
                    to,
                    data,
                };
                let message = kept.message();
                room.next_seq += 1;
                for &other in &room.connections {
                    let named = |to: PeerId| match &self.connections[&other] {
                        Connection::In { peer, .. } => *peer == to,
                        _ => false,
                    };
                    if kept.to.is_none_or(named) {
                        out.push(Output::Send(other, message.clone()));
                    }
                }
                room.recent_bytes += kept.data.len();
                self.kept_bytes += kept.data.len();
                room.recent.push_back(kept);
                while !room.recent.is_empty()
                    && (room.recent_bytes > KEEP_BYTES_PER_ROOM
                        || self.kept_bytes > self.config.replay_bytes)
                {
                    self.kept_bytes -= room.forget_oldest();
                }
            }
            (Connection::In { room, peer, .. }, ClientMessage::SfuOffer { sdp })
                if self.rooms[&room].mode == Mode::SFU =>
            {
                out.push(Output::SfuOffer {
                    id,
                    room,
                    peer,
                    sdp,
                });
            }
            _ => error(id, ErrorCode::Order, out),
        }
    }

    fn enter(
        &mut self,
        id: ConnectionId,
        room_id: RoomId,
        peer: PeerId,
        token: Token,
        missed: Option<u64>,
        out: &mut Vec<Output>,
    ) {
        let room = self
            .rooms
            .get_mut(&room_id)
            .expect("the room was just checked");
        let peers = room
            .connections
            .iter()
            .map(|other| match &self.connections[other] {
                Connection::In { peer, .. } => *peer,
                _ => unreachable!("a room holds only connections in it"),
            })
            .collect();
        for &other in &room.connections {
            out.push(Output::Send(other, ServerMessage::Arrived { peer }));
        }
        room.connections.push(id);
        out.push(Output::Send(
            id,
            ServerMessage::Entered {
                peer,
                token,
                peers,
                missed,
            },
        ));
        self.connections.insert(
            id,
            Connection::In {
                room: room_id,
                peer,
                token,
            },
        );
    }

    /// `held_until` keeps the place for the client to come back to.
    fn leave(&mut self, id: ConnectionId, held_until: Option<u64>, out: &mut Vec<Output>) {
        let Some(Connection::In {
            room: room_id,
            peer,
            token,
        }) = self.connections.remove(&id)
        else {
            return;
        };
        let room = self
            .rooms
            .get_mut(&room_id)
            .expect("a connection's room exists");
        room.connections.retain(|&other| other != id);
        if room.mode == Mode::SFU {
            out.push(Output::SfuGone(id));
        }
        for &other in &room.connections {
            out.push(Output::Send(other, ServerMessage::Departed { peer }));
        }
        if let Some(until) = held_until {
            room.places.push(Place { peer, token, until });
        }
        self.forget_if_empty(room_id);
    }

    fn forget_if_empty(&mut self, room_id: RoomId) {
        if self.rooms.get(&room_id).is_some_and(Room::is_empty)
            && let Some(room) = self.rooms.remove(&room_id)
        {
            self.kept_bytes -= room.recent_bytes;
        }
    }

    /// The place `token` has in the room, no longer held. A connection that is
    /// still open loses it: its client knows better than the server.
    fn take_place(&mut self, room: RoomId, token: Token, out: &mut Vec<Output>) -> Option<Place> {
        let open = self.rooms[&room].connections.iter().copied().find(|other| {
            matches!(&self.connections[other], Connection::In { token: t, .. } if *t == token)
        });
        if let Some(open) = open {
            self.leave(open, Some(self.now + HOLD_MS), out);
            out.push(Output::Close(open));
        }
        let places = &mut self.rooms.get_mut(&room)?.places;
        let index = places.iter().position(|place| place.token == token)?;
        Some(places.swap_remove(index))
    }

    fn capacity(&self, mode: Mode) -> usize {
        let members = match mode {
            Mode::P2P => P2P_MEMBERS,
            Mode::SFU => self.config.sfu_members,
        };
        members + SPARE_CONNECTIONS
    }
}

impl Room {
    fn is_empty(&self) -> bool {
        self.connections.is_empty() && self.places.is_empty()
    }

    fn forget_oldest(&mut self) -> usize {
        let bytes = self.recent.pop_front().map_or(0, |kept| kept.data.len());
        self.recent_bytes -= bytes;
        bytes
    }

    /// What `place` missed after the message `after`, if all of it is still
    /// here.
    fn since(&self, after: u64, place: &Place) -> Option<Vec<ServerMessage>> {
        let oldest = self.recent.front().map_or(self.next_seq, |kept| kept.seq);
        let next = after.checked_add(1)?;
        if next < oldest || next > self.next_seq {
            return None;
        }
        let missed = self
            .recent
            .iter()
            .filter(|kept| kept.seq >= next && kept.to.is_none_or(|to| to == place.peer));
        Some(missed.map(Kept::message).collect())
    }
}

impl Kept {
    fn message(&self) -> ServerMessage {
        ServerMessage::Message {
            seq: self.seq,
            from: self.from,
            data: self.data.clone(),
        }
    }
}

fn error(id: ConnectionId, code: ErrorCode, out: &mut Vec<Output>) {
    out.push(Output::Send(id, ServerMessage::Error { code }));
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has a source of randomness");
    bytes
}
