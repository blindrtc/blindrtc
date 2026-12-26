//! SPEC.md §4.5 and §4.7: connecting, knocking and coming back. What happens
//! inside the group is in `group`.
//!
//! No I/O: the caller feeds in server messages, requests and the time, and
//! carries out the outputs.

mod group;
mod knocking;
mod presence;

use crate::extension::{extensions_of, new_room, with_admins};
use crate::link::{Link, Mode, VERSION};
use crate::lobby::{self, LobbyMessage};
use crate::media::session::{Command, Signal};
use crate::wire::{
    ClientMessage, ErrorCode, GroupMessage, IceServer, LOBBY, MAX_CHAT_CHARS,
    MAX_GROUP_MESSAGE_BYTES, MAX_PASSWORD_BYTES, MLS, PeerId, RoomExtension, ServerMessage, Slots,
    Token, decode, encode,
};
use crate::{CIPHERSUITE, fingerprint, from_base64url, name};
use group::InRoom;
use knocking::{Early, Knocking, accept_welcome};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const KNOCK_REPEAT_MS: u64 = 15_000;
const GIVE_UP_MS: u64 = 300_000;
/// Messages kept to say again after a drop.
const MAX_OUTBOX: usize = 256;
const REMOVE_AFTER_MS: u64 = 60_000;
/// SPEC.md §4.3: the server is never silent for longer than 10 s.
const SILENT_MS: u64 = 25_000;
/// How long a member waits for another's first `here` before it asks.
const ASK_AFTER_MS: u64 = 5_000;
/// How long a member who was helped back may take before the next one's turn.
const HELP_MS: u64 = 3_000;
const REFRESH_AFTER_MS: u64 = 600_000;
/// SPEC.md §4.5: how long handing the room over may hold up whoever leaves.
const LEAVE_WITHIN_MS: u64 = 3_000;
/// How much later than the member before it each member refreshes the keys.
const NEXT_REFRESHER_MS: u64 = 10_000;

pub enum Input {
    Server(ServerMessage),
    Admit(Vec<u8>),
    Remove(u32),
    SetAdmin {
        leaf: u32,
        admin: bool,
    },
    Chat(String),
    /// The application's own message to the group (SPEC.md §4.4).
    App {
        kind: String,
        data: Vec<u8>,
    },
    Leave,
    /// A new connection to the server is open; the old one is gone.
    Reconnected,
    /// Which slots carry media now (SPEC.md §3.4).
    Slots(Slots),
    /// P2P negotiation from the browser for the member at `to`.
    Signal {
        to: u32,
        signal: Signal,
    },
    /// The browser's offer to the SFU.
    SfuOffer(String),
    Tick,
}

impl Input {
    /// A message longer than the group takes (SPEC.md §4.4); it is not sent.
    pub fn is_too_large(&self) -> bool {
        match self {
            Self::Chat(text) => text.chars().count() > MAX_CHAT_CHARS,
            Self::App { kind, data } => {
                kind.len() + data.len() > MAX_GROUP_MESSAGE_BYTES || {
                    let (kind, data) = (kind.clone(), data.clone());
                    encode(&GroupMessage::App { kind, data }).len() > MAX_GROUP_MESSAGE_BYTES
                }
            }
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Output {
    Send(ClientMessage),
    /// Close the connection to the server.
    Close,
    /// Give the connection up, if there is one, and open another at once.
    Reconnect,
    /// Keep this for as long as the tab lives (SPEC.md §4.7), replacing what
    /// was kept before. It holds the signature key.
    Save(String),
    /// Drop what was kept.
    Forget,
    Event(Event),
    /// The STUN and TURN servers to use from now on.
    IceServers(Vec<IceServer>),
    /// For the SDK's WebRTC (SPEC.md §3).
    Media(Command),
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Knock {
        applicant: Vec<u8>,
        name: String,
        fingerprint: [u8; 32],
    },
    /// It no longer waits: it was let in, went away or knocked anew.
    KnockGone {
        applicant: Vec<u8>,
    },
    Epoch(Epoch),
    Chat {
        leaf: u32,
        id: [u8; 8],
        text: String,
    },
    App {
        leaf: u32,
        kind: String,
        data: Vec<u8>,
    },
    ServerError(ErrorCode),
    Ended(End),
}

#[derive(Debug, PartialEq)]
pub struct Epoch {
    pub number: u64,
    pub leaf: u32,
    pub safety_code: String,
    pub sframe_base_key: [u8; 32],
    pub members: Vec<Member>,
}

#[derive(Debug, PartialEq)]
pub struct Member {
    pub leaf: u32,
    pub name: String,
    pub fingerprint: [u8; 32],
    pub admin: bool,
}

/// SPEC.md §4.7
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Left,
    Removed,
    /// The same person came back on another connection, such as a second tab.
    Replaced,
    NoAnswer,
    Unsupported,
    Full,
    /// The server lets only who knows its password open a room.
    Denied,
}

pub struct Room {
    me: Me,
    state: State,
    /// Of the last message on this connection.
    last_seq: Option<u64>,
    /// When the server last gave a sign of life, once it did.
    heard_at: Option<u64>,
    /// When it no longer waits for a room that is gone.
    give_up_waiting: Option<u64>,
}

struct Me {
    provider: OpenMlsRustCrypto,
    signer: SignatureKeyPair,
    credential: CredentialWithKey,
    name: String,
    link: Link,
    peer: Option<PeerId>,
    token: Option<Token>,
    /// To open the room with, now and again if everyone leaves it.
    password: String,
    /// The server lets this client open no room.
    denied: bool,
    /// The connections in the room, this one included.
    peers: HashSet<PeerId>,
    /// The room and its members in the last epoch this client saw before it
    /// lost its group (SPEC.md §4.7).
    known_room: Option<RoomExtension>,
    known_members: Vec<[u8; 32]>,
    slots: Slots,
}

/// SPEC.md §4.7: what a client keeps across a reload.
#[derive(Deserialize)]
struct Saved {
    link: String,
    name: String,
    key: SignatureKeyPair,
    room: String,
    members: Vec<String>,
    token: Option<String>,
    password: String,
}

#[derive(Serialize)]
struct ToSave<'a> {
    link: String,
    name: &'a str,
    key: &'a SignatureKeyPair,
    room: String,
    members: Vec<String>,
    token: Option<String>,
    password: &'a str,
}

enum State {
    Connecting(Option<Box<MlsGroup>>),
    /// The room was gone; join again at `retry_at`.
    Waiting {
        retry_at: u64,
        give_up: u64,
    },
    Knocking(Box<Knocking>),
    In(Box<InRoom>),
    Ended,
}

impl Me {
    fn new(name: &str, signer: SignatureKeyPair, link: Link) -> Self {
        let name = name::from(name);
        let provider = OpenMlsRustCrypto::default();
        signer
            .store(provider.storage())
            .expect("memory storage writes");
        let credential = CredentialWithKey {
            credential: BasicCredential::new(name.as_bytes().to_vec()).into(),
            signature_key: signer.to_public_vec().into(),
        };
        Self {
            provider,
            signer,
            credential,
            name,
            link,
            peer: None,
            token: None,
            password: String::new(),
            denied: false,
            peers: HashSet::new(),
            known_room: None,
            known_members: Vec::new(),
            slots: Slots::default(),
        }
    }

    fn fingerprint(&self) -> [u8; 32] {
        fingerprint(self.signer.public())
    }

    /// The room with this client as its only admin, if it was one.
    fn room_alone(&self) -> Option<RoomExtension> {
        let mine = self.fingerprint();
        let room = self.known_room.as_ref()?;
        room.admins
            .contains(&mine)
            .then(|| with_admins(room, vec![mine], &self.link, &self.signer))
    }

    fn new_group(&self, room: &RoomExtension) -> MlsGroup {
        MlsGroup::new(
            &self.provider,
            &self.signer,
            &create_config(room),
            self.credential.clone(),
        )
        .expect("a new group can be made")
    }
}

impl Room {
    /// `password` is what the server asks for, or empty (SPEC.md §4.3).
    pub fn create(name: &str, mode: Mode, password: &str) -> (Self, Vec<Output>) {
        let signer = new_signer();
        let link = Link::new(mode, &fingerprint(signer.public()));
        let mut me = Me::new(name, signer, link);
        me.password = password.to_owned();
        let group = me.new_group(&new_room(mode, me.fingerprint()));
        let room = Self {
            me,
            last_seq: None,
            heard_at: None,
            give_up_waiting: None,
            state: State::Connecting(Some(Box::new(group))),
        };
        (room, vec![hello()])
    }

    pub fn join(link: Link, name: &str) -> (Self, Vec<Output>) {
        let room = Self {
            me: Me::new(name, new_signer(), link),
            last_seq: None,
            heard_at: None,
            give_up_waiting: None,
            state: State::Connecting(None),
        };
        (room, vec![hello()])
    }

    /// After a reload, from what the last `Output::Save` held (SPEC.md §4.7).
    pub fn restore(saved: &str) -> Option<(Self, Vec<Output>)> {
        let saved: Saved = serde_json::from_str(saved).ok()?;
        let link = Link::parse(&saved.link).ok()?;
        let mut me = Me::new(&saved.name, saved.key, link);
        me.password = saved.password;
        me.token = saved
            .token
            .and_then(|token| from_base64url(&token)?.try_into().ok());
        me.known_room = from_base64url(&saved.room).and_then(|room| decode(&room));
        me.known_members = saved
            .members
            .iter()
            .filter_map(|member| from_base64url(member)?.try_into().ok())
            .collect();
        let room = Self {
            me,
            last_seq: None,
            heard_at: None,
            give_up_waiting: None,
            state: State::Connecting(None),
        };
        Some((room, vec![hello()]))
    }

    pub fn link(&self) -> &Link {
        &self.me.link
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.me.fingerprint()
    }

    pub fn next_deadline(&self) -> Option<u64> {
        let of_state = match &self.state {
            State::Knocking(knocking) => Some(knocking.next_knock.min(knocking.give_up)),
            State::Waiting { retry_at, give_up } => Some((*retry_at).min(*give_up)),
            State::In(room) => room.next_deadline(&self.me),
            State::Connecting(_) => None,
            State::Ended => return None,
        };
        let silent_at = self.heard_at.map(|heard_at| heard_at + SILENT_MS);
        of_state.into_iter().chain(silent_at).min()
    }

    pub fn handle(&mut self, input: Input, now: u64) -> Vec<Output> {
        let mut out = Vec::new();
        if input.is_too_large() {
            return out;
        }
        match input {
            Input::Server(message) => {
                self.heard_at = Some(now);
                self.on_server(message, now, &mut out);
            }
            Input::Tick => self.tick(now, &mut out),
            Input::Reconnected => {
                self.heard_at = Some(now);
                self.reconnect(&mut out);
            }
            Input::Slots(slots) => {
                self.me.slots = slots;
                if let State::In(room) = &mut self.state {
                    room.say_here(&self.me, Vec::new(), &mut out);
                }
            }
            Input::Leave if !matches!(self.state, State::In(_) | State::Ended) => {
                out.push(Output::Close);
                self.end(End::Left, &mut out);
            }
            input => {
                if let State::In(room) = &mut self.state {
                    match input {
                        Input::Admit(applicant) => room.admit(&self.me, applicant, &mut out),
                        Input::Remove(leaf) => room.remove(&self.me, vec![leaf], &mut out),
                        Input::SetAdmin { leaf, admin } => {
                            room.set_admin(&self.me, leaf, admin, &mut out)
                        }
                        Input::Chat(text) => room.chat(&self.me, text, &mut out),
                        Input::App { kind, data } => room.app(&self.me, kind, data, &mut out),
                        Input::Leave => room.leave(&self.me, now, &mut out),
                        Input::Signal { to, signal } => room.signal(&self.me, to, signal, &mut out),
                        Input::SfuOffer(sdp) if self.me.link.mode == Mode::SFU => {
                            out.push(Output::Send(ClientMessage::SfuOffer { sdp }));
                        }
                        _ => {}
                    }
                }
            }
        }
        if let State::In(room) = &self.state
            && let Some(end) = room.ended
        {
            if end == End::Left {
                out.push(Output::Close);
            }
            self.end(end, &mut out);
        }
        out
    }

    fn on_server(&mut self, message: ServerMessage, now: u64, out: &mut Vec<Output>) {
        match message {
            ServerMessage::Ready { ice_servers } => {
                out.push(Output::IceServers(ice_servers));
                if self.me.password.len() > MAX_PASSWORD_BYTES {
                    out.push(Output::Close);
                    self.end(End::Denied, out);
                } else {
                    out.push(self.enter_room());
                }
            }
            ServerMessage::Entered {
                peer,
                token,
                peers,
                missed,
            } => {
                self.me.peers = peers.into_iter().collect();
                self.me.peers.insert(peer);
                self.me.peer = Some(peer);
                self.me.token = Some(token);
                if let (State::In(room), Some(missed)) = (&mut self.state, missed) {
                    room.resume(&self.me, missed, now, out);
                } else {
                    self.last_seq = None;
                    self.drop_group(out);
                    self.entered(now, out);
                }
            }
            ServerMessage::Arrived { peer } => {
                self.me.peers.insert(peer);
                if let State::In(room) = &mut self.state {
                    room.on_peers(&self.me, now, out);
                    room.on_returned(&self.me, peer, out);
                }
            }
            ServerMessage::Departed { peer } => {
                self.me.peers.remove(&peer);
                if let State::In(room) = &mut self.state {
                    room.on_peers(&self.me, now, out);
                }
            }
            ServerMessage::Message { seq, from, data } => {
                self.last_seq = Some(seq);
                self.on_message(from, &data, now, out);
                if let State::In(room) = &mut self.state {
                    room.delivered(&self.me, now, out);
                }
            }
            ServerMessage::SfuAnswer { sdp, tracks } => {
                if let State::In(room) = &mut self.state {
                    out.push(Output::Media(Command::SfuAnswer { sdp }));
                    room.sfu_tracks(&self.me, tracks, out);
                }
            }
            ServerMessage::SfuRenegotiate { video, audio } => {
                if let State::In(_) = self.state {
                    out.push(Output::Media(Command::SfuRenegotiate { video, audio }));
                }
            }
            ServerMessage::Alive => {}
            ServerMessage::Error { code } => match code {
                ErrorCode::Unsupported => self.end(End::Unsupported, out),
                ErrorCode::Full => self.end(End::Full, out),
                ErrorCode::NoRoom => self.room_gone(now, out),
                ErrorCode::Exists => {
                    self.state = State::Connecting(None);
                    out.push(self.enter_room());
                }
                ErrorCode::Denied if self.me.known_room.is_none() => {
                    out.push(Output::Close);
                    self.end(End::Denied, out);
                }
                ErrorCode::Denied => {
                    self.me.denied = true;
                    self.state = State::Connecting(None);
                    self.room_gone(now, out);
                }
                ErrorCode::Mismatch | ErrorCode::Order => {
                    out.push(Output::Event(Event::ServerError(code)));
                }
            },
        }
    }

    fn on_message(&mut self, from: PeerId, data: &[u8], now: u64, out: &mut Vec<Output>) {
        match data.split_first() {
            Some((&LOBBY, sealed)) => self.on_lobby(from, sealed, now, out),
            Some((&MLS, message)) => match &mut self.state {
                State::In(room) => room.on_mls(&self.me, from, message, now, out),
                State::Knocking(knocking) => {
                    let message = message.to_vec();
                    knocking.keep(&self.me, Early::Mls { from, message }, now);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// SPEC.md §4.7: whoever was an admin opens the room again with a new group,
    /// if the server lets it; anyone else tries again later.
    fn room_gone(&mut self, now: u64, out: &mut Vec<Output>) {
        self.drop_group(out);
        if !matches!(self.state, State::Connecting(None)) {
            return;
        }
        if let Some(room) = self.me.room_alone().filter(|_| !self.me.denied) {
            self.state = State::Connecting(Some(Box::new(self.me.new_group(&room))));
        } else {
            self.state = State::Waiting {
                retry_at: now + KNOCK_REPEAT_MS,
                give_up: *self.give_up_waiting.get_or_insert(now + GIVE_UP_MS),
            };
            return;
        }
        out.push(self.enter_room());
    }

    /// `create` when this client holds a new group, `join` otherwise. A
    /// connection whose `create` or `join` failed is still ready for another
    /// (SPEC.md §4.3), so this never says `hello` again.
    fn enter_room(&self) -> Output {
        let room = self.me.link.room_id();
        let mode = self.me.link.mode;
        Output::Send(match self.state {
            State::Connecting(Some(_)) => ClientMessage::Create {
                room,
                mode,
                password: self.me.password.clone(),
            },
            _ => ClientMessage::Join {
                room,
                mode,
                replaces: self.me.token,
                after: match self.state {
                    State::In(_) => self.last_seq,
                    _ => None,
                },
            },
        })
    }

    /// SPEC.md §4.7: a member keeps its group, in case the server lets it go
    /// on where it was.
    fn reconnect(&mut self, out: &mut Vec<Output>) {
        match &mut self.state {
            State::In(room) if self.last_seq.is_some() => room.wait_for_missed(),
            State::Ended => return,
            _ => {
                self.drop_group(out);
                self.state = State::Connecting(None);
            }
        }
        out.push(hello());
    }

    /// It cannot go on where it was: only its identity stays, as after a
    /// reload.
    fn drop_group(&mut self, out: &mut Vec<Output>) {
        if let State::In(room) = &mut self.state {
            room.close_media(out);
            self.me.known_room = room.extension();
            self.me.known_members = room.members();
            room.group
                .delete(self.me.provider.storage())
                .expect("memory storage deletes");
            self.state = State::Connecting(None);
        }
    }

    fn entered(&mut self, now: u64, out: &mut Vec<Output>) {
        self.give_up_waiting = None;
        match std::mem::replace(&mut self.state, State::Ended) {
            State::Connecting(Some(group)) => {
                self.state = State::In(InRoom::start(&self.me, *group, now, out));
            }
            State::Connecting(None) => {
                let mut knocking = Box::new(Knocking::new(&self.me, now + GIVE_UP_MS));
                knocking.knock(&self.me, now, out);
                self.state = State::Knocking(knocking);
            }
            other => self.state = other,
        }
    }

    fn on_lobby(&mut self, from: PeerId, sealed: &[u8], now: u64, out: &mut Vec<Output>) {
        if let State::Knocking(knocking) = &mut self.state
            && self.me.peer == Some(from)
            && let Some(rejoin) = knocking.sent.take_if(|rejoin| rejoin.sealed == sealed)
        {
            self.state = State::In(InRoom::start(&self.me, rejoin.group, now, out));
            return;
        }
        let Ok(message) = lobby::open(&self.me.link, sealed) else {
            return;
        };
        match (&mut self.state, message) {
            (State::In(room), LobbyMessage::Knock { key_package }) => {
                room.on_knock(&self.me, from, &key_package, now, out);
            }
            (State::In(room), LobbyMessage::Rejoin { commit }) => {
                room.on_rejoin(&self.me, &commit, now, out);
            }
            (State::Knocking(knocking), LobbyMessage::Rejoin { commit }) => {
                knocking.keep(&self.me, Early::Rejoin { commit }, now);
            }
            (State::Knocking(knocking), LobbyMessage::Welcome { to, welcome }) => {
                if to == knocking.applicant
                    && let Some(group) = accept_welcome(&self.me, knocking, &welcome)
                {
                    let early = std::mem::take(&mut knocking.early);
                    let mut room = InRoom::start(&self.me, group, now, out);
                    for early in early {
                        match early {
                            Early::Mls { from, message } => {
                                room.on_mls(&self.me, from, &message, now, out);
                            }
                            Early::Rejoin { commit } => {
                                room.on_rejoin(&self.me, &commit, now, out);
                            }
                        }
                    }
                    self.state = State::In(room);
                }
            }
            (State::Knocking(knocking), LobbyMessage::GroupInfo { to, group_info }) => {
                if to == knocking.applicant {
                    knocking.rejoin(&self.me, &group_info, now, out);
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, now: u64, out: &mut Vec<Output>) {
        match &mut self.state {
            State::Knocking(knocking) if now >= knocking.give_up => self.end(End::NoAnswer, out),
            State::Knocking(knocking) if now >= knocking.next_knock => {
                knocking.knock(&self.me, now, out);
            }
            State::Waiting { give_up, .. } if now >= *give_up => self.end(End::NoAnswer, out),
            State::Waiting { retry_at, .. } if now >= *retry_at => {
                self.state = State::Connecting(None);
                out.push(self.enter_room());
            }
            State::In(room) => room.tick(&self.me, now, out),
            _ => {}
        }
        if !matches!(self.state, State::Ended)
            && self.heard_at.is_some_and(|at| now >= at + SILENT_MS)
        {
            // The next one may hang as well.
            self.heard_at = Some(now);
            out.push(Output::Reconnect);
        }
    }

    fn end(&mut self, end: End, out: &mut Vec<Output>) {
        if let State::In(room) = &mut self.state {
            room.close_media(out);
        }
        self.state = State::Ended;
        out.push(Output::Forget);
        out.push(Output::Event(Event::Ended(end)));
    }
}

fn new_signer() -> SignatureKeyPair {
    SignatureKeyPair::new(CIPHERSUITE.signature_algorithm()).expect("an ML-DSA key can be made")
}

pub(crate) fn capabilities() -> Capabilities {
    Capabilities::new(
        None,
        Some(&[CIPHERSUITE]),
        Some(&[ExtensionType::Unknown(crate::extension::ROOM_EXTENSION)]),
        None,
        Some(&[CredentialType::Basic]),
    )
}

/// SPEC.md §4.2
fn create_config(room: &RoomExtension) -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(CIPHERSUITE)
        .capabilities(capabilities())
        .with_group_context_extensions(extensions_of(room))
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(1)
        .build()
}

fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(1)
        .build()
}

fn hello() -> Output {
    Output::Send(ClientMessage::Hello { v: VERSION })
}

fn send(tag: u8, bytes: &[u8]) -> Output {
    send_message(tag, bytes, None)
}

/// Only to the connection `peer`: the others could not read it, or know it.
fn send_to(peer: PeerId, tag: u8, bytes: &[u8]) -> Output {
    send_message(tag, bytes, Some(peer))
}

fn send_message(tag: u8, bytes: &[u8], to: Option<PeerId>) -> Output {
    let mut data = Vec::with_capacity(1 + bytes.len());
    data.push(tag);
    data.extend_from_slice(bytes);
    Output::Send(ClientMessage::Send { to, data })
}
