//! A pretend blindrtc-server for one room: it answers hello, create and join,
//! and hands every `send` to every connection in one order, the sender's own
//! included (SPEC.md §4.3). Time moves only when a test moves it.
//!
//! A client's connections are kept apart from the client: after a reload the
//! old connection stays open until the server notices, as a real one does.

use blindrtc_core::link::Mode;
use blindrtc_core::media::session::Command;
use blindrtc_core::room::{End, Epoch, Event, Input, Output, Room};
use blindrtc_core::wire::{ClientMessage, ErrorCode, PeerId, ServerMessage, Token};
use std::collections::VecDeque;

pub struct Client {
    pub room: Room,
    pub events: Vec<Event>,
    /// What the client last asked to keep across a reload.
    pub saved: Option<String>,
    connection: Option<usize>,
    /// Messages to this client are dropped, as if its tab froze.
    pub frozen: bool,
    /// Its network fails without a word: its connection stays open, and
    /// nothing gets through until it opens another.
    pub cut_off: bool,
    /// How often it asked for another connection.
    pub reconnects: usize,
    /// The `data` of every message it got.
    pub got: Vec<Vec<u8>>,
    /// What the room asked the SDK's WebRTC to do, in order.
    pub media: Vec<Command>,
    /// The SDP of each `sfu_offer` it sent.
    pub sfu_offers: Vec<String>,
}

struct Connection {
    client: usize,
    peer: PeerId,
    token: Token,
    entered: bool,
    /// Until when a connection that was lost can go on.
    held_until: Option<u64>,
}

const HELD_MS: u64 = 60_000;
const ALIVE_MS: u64 = 10_000;

#[derive(Default)]
pub struct Sim {
    pub now: u64,
    /// This client loses its connection right after it sends a message with
    /// this tag, before the message comes back to it.
    pub drop_after_sending: Option<(usize, u8)>,
    /// The first client cannot read what the second says to the group, as when
    /// it comes after two commits.
    pub unread: Option<(usize, usize)>,
    /// Each connection gets its own messages in order, but which one gets its
    /// next first is random, from this seed.
    pub shuffled: Option<u64>,
    pub clients: Vec<Client>,
    /// Every `data` the server handed out, with its sender, in order.
    pub log: Vec<(PeerId, Vec<u8>)>,
    /// Whom each message in `log` was for, if not for everyone.
    log_to: Vec<Option<PeerId>>,
    /// The server keeps no messages for who comes back.
    pub forgetful: bool,
    /// What the server asks for to open a room, if not empty.
    pub password: String,
    connections: Vec<Connection>,
    inbox: VecDeque<(usize, ServerMessage)>,
}

/// A name as an id of `N` bytes.
pub fn name_bytes<const N: usize>(name: &str) -> [u8; N] {
    let mut bytes = name.bytes();
    std::array::from_fn(|_| bytes.next().unwrap_or(0))
}

impl Sim {
    /// A room where the first person admitted the others.
    pub fn with<const N: usize>(mode: Mode, names: [&str; N]) -> (Self, [usize; N]) {
        let mut sim = Self::default();
        let first = sim.open_room(names[0], mode);
        let people = std::array::from_fn(|index| {
            if index == 0 {
                return first;
            }
            let person = sim.knock(first, names[index]);
            sim.admit(first, names[index]);
            person
        });
        (sim, people)
    }

    pub fn add(&mut self, room: (Room, Vec<Output>)) -> usize {
        let index = self.add_only(room);
        self.run();
        index
    }

    /// As `add`, but nothing is delivered yet.
    pub fn add_only(&mut self, (room, outputs): (Room, Vec<Output>)) -> usize {
        let index = self.clients.len();
        self.clients.push(Client {
            room,
            events: Vec::new(),
            saved: None,
            connection: None,
            frozen: false,
            cut_off: false,
            reconnects: 0,
            got: Vec::new(),
            media: Vec::new(),
            sfu_offers: Vec::new(),
        });
        self.outputs(index, outputs);
        index
    }

    pub fn input(&mut self, index: usize, input: Input) {
        self.inputs(vec![(index, input)]);
    }

    /// Several clients act before the server delivers anything, so their
    /// messages cross on the way.
    pub fn inputs(&mut self, inputs: Vec<(usize, Input)>) {
        let outputs: Vec<_> = inputs
            .into_iter()
            .map(|(index, input)| (index, self.clients[index].room.handle(input, self.now)))
            .collect();
        for (index, outputs) in outputs {
            self.outputs(index, outputs);
        }
        self.run();
    }

    /// Moves time forward, firing each client's deadlines in order.
    pub fn advance(&mut self, ms: u64) {
        self.advance_with(ms, usize::MAX);
    }

    /// As `advance`, with only a few deliveries at each deadline.
    pub fn advance_some(&mut self, ms: u64) {
        self.advance_with(ms, 5);
    }

    fn advance_with(&mut self, ms: u64, deliveries: usize) {
        self.run_some(deliveries);
        let target = self.now + ms;
        let mut ticks_at_now = 0;
        loop {
            let due = self
                .clients
                .iter()
                .enumerate()
                .filter(|(_, client)| !client.frozen)
                .filter_map(|(index, client)| Some((client.room.next_deadline()?, index)))
                .filter(|(deadline, _)| *deadline <= target)
                .min();
            // The server says every 10 s that it is there.
            let alive_at = (self.now / ALIVE_MS + 1) * ALIVE_MS;
            if alive_at <= target && due.is_none_or(|(deadline, _)| alive_at <= deadline) {
                self.now = alive_at;
                self.say_alive();
                continue;
            }
            let Some((deadline, index)) = due else { break };
            ticks_at_now = if deadline <= self.now {
                ticks_at_now + 1
            } else {
                0
            };
            assert!(
                ticks_at_now < 100,
                "client {index} keeps asking for a past deadline"
            );
            self.now = self.now.max(deadline);
            self.input_only(index, Input::Tick);
            self.run_some(deliveries);
        }
        self.now = target;
    }

    fn say_alive(&mut self) {
        for index in 0..self.clients.len() {
            let client = &self.clients[index];
            if client.connection.is_some() && !client.frozen && !client.cut_off {
                self.input_only(index, Input::Server(ServerMessage::Alive));
            }
        }
    }

    /// Sends `data` as a connection that is not one of the clients.
    pub fn inject(&mut self, from: &str, data: Vec<u8>) {
        let peer = name_bytes(from);
        self.tell_everyone(|| ServerMessage::Arrived { peer });
        self.deliver(name_bytes(from), data, None);
        self.run();
    }

    /// Hands one of the `log`'s messages to a client that missed it.
    pub fn hand(&mut self, index: usize, (from, data): (PeerId, Vec<u8>)) {
        let message = ServerMessage::Message {
            seq: self.log.len() as u64 - 1,
            from,
            data,
        };
        self.input(index, Input::Server(message));
    }

    /// The tab reloads: the client starts again from what it saved. Its old
    /// connection stays open until the server notices.
    pub fn reload(&mut self, index: usize) {
        let saved = self.clients[index]
            .saved
            .clone()
            .expect("something was saved");
        self.reload_from(index, &saved);
    }

    pub fn reload_from(&mut self, index: usize, saved: &str) {
        let (room, outputs) = Room::restore(saved).expect("the saved state reads");
        self.clients[index].room = room;
        self.clients[index].events.clear();
        self.clients[index].connection = None;
        self.outputs(index, outputs);
        self.run();
    }

    /// The server notices that every connection no client uses is gone.
    pub fn drop_stale_connections(&mut self) {
        let stale: Vec<_> = (0..self.connections.len())
            .filter(|&connection| self.connections[connection].entered)
            .filter(|&connection| {
                let client = self.connections[connection].client;
                self.clients[client].connection != Some(connection)
            })
            .collect();
        for connection in stale {
            self.close_connection(connection);
        }
        self.run();
    }

    /// The network drops `index`'s connection; the server notices at once,
    /// the client only when it is told.
    pub fn disconnect(&mut self, index: usize) {
        if let Some(connection) = self.clients[index].connection.take() {
            self.close_connection(connection);
        }
        self.run();
    }

    pub fn reconnect(&mut self, index: usize) {
        self.input(index, Input::Reconnected);
    }

    pub fn open_room(&mut self, name: &str, mode: Mode) -> usize {
        self.open_room_with(name, mode, "")
    }

    pub fn open_room_with(&mut self, name: &str, mode: Mode, password: &str) -> usize {
        self.add(Room::create(name, mode, password))
    }

    pub fn knock(&mut self, admin: usize, name: &str) -> usize {
        let link = self.clients[admin].room.link().clone();
        self.add(Room::join(link, name))
    }

    /// The knocks `index` was shown, as (applicant id, name).
    pub fn knocks(&self, index: usize) -> Vec<(Vec<u8>, String)> {
        self.clients[index]
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Knock {
                    applicant, name, ..
                } => Some((applicant.clone(), name.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn applicant(&self, admin: usize, name: &str) -> Vec<u8> {
        self.knocks(admin)
            .into_iter()
            .rev()
            .find(|(_, knocker)| knocker == name)
            .map(|(applicant, _)| applicant)
            .expect("the person knocked")
    }

    pub fn admit(&mut self, admin: usize, name: &str) {
        let applicant = self.applicant(admin, name);
        self.input(admin, Input::Admit(applicant));
    }

    pub fn ended(&self, index: usize) -> Option<End> {
        self.clients[index]
            .events
            .iter()
            .find_map(|event| match event {
                Event::Ended(end) => Some(*end),
                _ => None,
            })
    }

    /// The members `index` sees now, as (name, admin).
    pub fn members(&self, index: usize) -> Vec<(String, bool)> {
        self.epoch(index)
            .members
            .iter()
            .map(|member| (member.name.clone(), member.admin))
            .collect()
    }

    pub fn names(&self, index: usize) -> Vec<String> {
        let members = self.members(index).into_iter();
        members.map(|(name, _)| name).collect()
    }

    pub fn chats(&self, index: usize) -> Vec<&str> {
        let events = self.clients[index].events.iter();
        events
            .filter_map(|event| match event {
                Event::Chat { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn assert_one_epoch(&self, people: &[usize]) {
        let codes: Vec<_> = people
            .iter()
            .map(|&index| &self.epoch(index).safety_code)
            .collect();
        assert!(codes.iter().all(|code| *code == codes[0]), "{codes:?}");
    }

    pub fn epoch(&self, index: usize) -> &Epoch {
        self.clients[index]
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                Event::Epoch(epoch) => Some(epoch),
                _ => None,
            })
            .expect("the client is in the room")
    }

    /// The connection `index` uses now.
    pub fn peer(&self, index: usize) -> PeerId {
        let connection = self.clients[index]
            .connection
            .expect("the client is connected");
        self.connections[connection].peer
    }

    pub fn is_in(&self, index: usize) -> bool {
        self.clients[index]
            .events
            .iter()
            .any(|event| matches!(event, Event::Epoch(_)))
    }

    /// Whether it is in the group and has a connection.
    pub fn holds_the_group(&self, index: usize) -> bool {
        let connection = self.clients[index].connection;
        self.is_in(index) && connection.is_some_and(|known| self.connections[known].entered)
    }

    fn outputs(&mut self, index: usize, outputs: Vec<Output>) {
        for output in outputs {
            match output {
                Output::Event(event) => self.clients[index].events.push(event),
                Output::Send(message) => self.server(index, message),
                Output::Close => self.disconnect_quietly(index),
                Output::Reconnect => {
                    self.clients[index].reconnects += 1;
                    // Without a connection, it has no network at all.
                    if self.clients[index].connection.take().is_some() {
                        self.clients[index].cut_off = false;
                        self.input_only(index, Input::Reconnected);
                    }
                }
                Output::Save(saved) => self.clients[index].saved = Some(saved),
                Output::Forget => self.clients[index].saved = None,
                Output::IceServers(_) => {}
                Output::Media(command) => self.clients[index].media.push(command),
            }
        }
    }

    fn server(&mut self, index: usize, message: ClientMessage) {
        if self.clients[index].cut_off {
            return;
        }
        if let (ClientMessage::Hello { .. }, Some(connection)) =
            (&message, self.clients[index].connection)
        {
            return self.error(connection, ErrorCode::Order);
        }
        if let ClientMessage::Hello { .. } = message {
            let connection = self.connections.len();
            self.connections.push(Connection {
                client: index,
                peer: name_bytes(&format!("peer{connection}")),
                token: name_bytes(&format!("token{connection}")),
                entered: false,
                held_until: None,
            });
            self.clients[index].connection = Some(connection);
            let ready = ServerMessage::Ready {
                ice_servers: Vec::new(),
            };
            self.inbox.push_back((connection, ready));
            return;
        }
        let Some(connection) = self.clients[index].connection else {
            return;
        };
        let now = self.now;
        for known in &mut self.connections {
            known.held_until = known.held_until.filter(|until| now < *until);
        }
        let room_open = |sim: &Self| {
            let mut known = sim.connections.iter();
            known.any(|known| known.entered || known.held_until.is_some())
        };
        if let ClientMessage::Join {
            replaces: Some(token),
            after,
            ..
        } = &message
        {
            let of_token = |known: &Connection| known.token == *token;
            if let Some(old) = self.connections.iter().position(of_token) {
                self.close_connection(old);
                let held = self.connections[old].held_until.take().is_some();
                if let Some(after) = after.filter(|_| held && !self.forgetful) {
                    return self.resume(old, connection, after);
                }
            }
        }
        match message {
            ClientMessage::Hello { .. } => {}
            ClientMessage::Create { password, .. }
                if !self.password.is_empty() && password != self.password =>
            {
                self.error(connection, ErrorCode::Denied)
            }
            ClientMessage::Create { .. } if room_open(self) => {
                self.error(connection, ErrorCode::Exists)
            }
            ClientMessage::Join { .. } if !room_open(self) => {
                self.error(connection, ErrorCode::NoRoom)
            }
            ClientMessage::Create { .. } | ClientMessage::Join { .. } => {
                let peer = self.connections[connection].peer;
                let peers = self
                    .connections
                    .iter()
                    .filter(|known| known.entered)
                    .map(|known| known.peer)
                    .collect();
                self.tell_everyone(|| ServerMessage::Arrived { peer });
                self.connections[connection].entered = true;
                // Whatever group it had, it goes on without it.
                let events = &mut self.clients[index].events;
                events.retain(|event| !matches!(event, Event::Epoch(_)));
                let token = self.connections[connection].token;
                let entered = ServerMessage::Entered {
                    peer,
                    token,
                    peers,
                    missed: None,
                };
                self.inbox.push_back((connection, entered));
            }
            ClientMessage::Send { data, to } => {
                let from = self.connections[connection].peer;
                self.deliver(from, data, to);
                let tag = self.log.last().unwrap().1[0];
                if self.drop_after_sending == Some((index, tag)) {
                    self.drop_after_sending = None;
                    self.disconnect_quietly(index);
                }
            }
            ClientMessage::SfuOffer { sdp } => {
                let client = self.connections[connection].client;
                self.clients[client].sfu_offers.push(sdp);
            }
        }
    }

    /// SPEC.md §4.3: the new connection goes on as the old one.
    fn resume(&mut self, old: usize, connection: usize, after: u64) {
        let peer = self.connections[old].peer;
        let token = std::mem::take(&mut self.connections[old].token);
        let others = self.connections.iter().filter(|known| known.entered);
        let peers = others.map(|known| known.peer).collect();
        self.tell_everyone(|| ServerMessage::Arrived { peer });
        let resumed = &mut self.connections[connection];
        resumed.entered = true;
        resumed.peer = peer;
        resumed.token = token;
        let missed: Vec<_> = (after as usize + 1..self.log.len())
            .filter(|&seq| self.log_to[seq].as_ref().is_none_or(|to| *to == peer))
            .map(|seq| ServerMessage::Message {
                seq: seq as u64,
                from: self.log[seq].0,
                data: self.log[seq].1.clone(),
            })
            .collect();
        let entered = ServerMessage::Entered {
            peer,
            token,
            peers,
            missed: Some(missed.len() as u64),
        };
        for message in std::iter::once(entered).chain(missed) {
            self.inbox.push_back((connection, message));
        }
    }

    fn error(&mut self, connection: usize, code: ErrorCode) {
        self.inbox
            .push_back((connection, ServerMessage::Error { code }));
    }

    fn disconnect_quietly(&mut self, index: usize) {
        if let Some(connection) = self.clients[index].connection.take() {
            self.close_connection(connection);
        }
    }

    fn close_connection(&mut self, connection: usize) {
        if !self.connections[connection].entered {
            return;
        }
        self.connections[connection].entered = false;
        self.connections[connection].held_until = Some(self.now + HELD_MS);
        let peer = self.connections[connection].peer;
        self.tell_everyone(|| ServerMessage::Departed { peer });
    }

    fn tell_everyone(&mut self, message: impl Fn() -> ServerMessage) {
        for (connection, known) in self.connections.iter().enumerate() {
            if known.entered {
                self.inbox.push_back((connection, message()));
            }
        }
    }

    fn deliver(&mut self, from: PeerId, data: Vec<u8>, to: Option<PeerId>) {
        self.log.push((from, data.clone()));
        self.log_to.push(to);
        let message = ServerMessage::Message {
            seq: self.log.len() as u64 - 1,
            from,
            data,
        };
        for (connection, known) in self.connections.iter().enumerate() {
            if known.entered && to.as_ref().is_none_or(|to| *to == known.peer) {
                self.inbox.push_back((connection, message.clone()));
            }
        }
    }

    fn run(&mut self) {
        self.run_some(usize::MAX);
    }

    /// The next number of the sequence that starts at the seed.
    pub fn random(&mut self, below: usize) -> usize {
        let state = self.shuffled.as_mut().expect("a seed");
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*state >> 33) as usize % below
    }

    /// Delivers at most `count` messages. One to a connection its client has
    /// left behind goes nowhere.
    pub fn run_some(&mut self, count: usize) {
        for _ in 0..count {
            let next = if self.shuffled.is_some() && !self.inbox.is_empty() {
                let any = self.random(self.inbox.len());
                let connection = self.inbox[any].0;
                self.inbox.iter().position(|(to, _)| *to == connection)
            } else {
                Some(0)
            };
            let Some((connection, message)) = next.and_then(|next| self.inbox.remove(next)) else {
                return;
            };
            let index = self.connections[connection].client;
            let client = &self.clients[index];
            if client.connection != Some(connection) || client.frozen || client.cut_off {
                continue;
            }
            if let ServerMessage::Message { data, from, .. } = &message {
                let unread = self.unread.is_some_and(|(reader, sender)| {
                    let sender = self.clients[sender].connection;
                    reader == index
                        && data[0] == 0x02
                        && sender.is_some_and(|sender| self.connections[sender].peer == *from)
                });
                if unread {
                    continue;
                }
                self.clients[index].got.push(data.clone());
            }
            let outputs = self.clients[index]
                .room
                .handle(Input::Server(message), self.now);
            self.outputs(index, outputs);
        }
    }

    /// As `input`, but nothing is delivered yet.
    pub fn input_only(&mut self, index: usize, input: Input) {
        let outputs = self.clients[index].room.handle(input, self.now);
        self.outputs(index, outputs);
    }

    /// The connection drops and the client opens another, now or after a
    /// reload. Nothing is delivered yet.
    pub fn come_back(&mut self, index: usize, reloads: bool) {
        self.disconnect_quietly(index);
        let saved = self.clients[index].saved.clone();
        match saved.filter(|_| reloads) {
            Some(saved) => {
                self.clients[index].events.clear();
                let (room, outputs) = Room::restore(&saved).expect("the saved state reads");
                self.clients[index].room = room;
                self.outputs(index, outputs);
            }
            None => self.input_only(index, Input::Reconnected),
        }
    }
}
