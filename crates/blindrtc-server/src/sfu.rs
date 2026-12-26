//! SPEC.md §3.6: the SFU. It forwards each member's streams to the others in
//! its room without reading them: what it forwards is SFrame ciphertext.
//!
//! No I/O: the caller passes in offers, datagrams and the time, and carries out
//! the outputs.

use crate::relay::ConnectionId;
use blindrtc_wire::{PeerId, RoomId, ServerMessage, Slot, Track};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use str0m::change::SdpOffer;
use str0m::media::{KeyframeRequestKind, MediaData, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output as RtcOutput, Rtc};

/// A sender is asked for a key frame at most this often.
const KEYFRAME_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq)]
pub enum Output {
    Send(ConnectionId, ServerMessage),
    Transmit {
        destination: SocketAddr,
        contents: Vec<u8>,
    },
}

pub struct Sfu {
    address: SocketAddr,
    members: HashMap<ConnectionId, Member>,
}

struct Member {
    room: RoomId,
    peer: PeerId,
    rtc: Rtc,
    /// The four sending lines, in slot order.
    sending: Vec<Mid>,
    lines: Vec<Line>,
    /// Streams whose first packet arrived.
    on: HashSet<Slot>,
    /// `sfu_renegotiate` was sent and no offer came since.
    asked: bool,
    keyframe_asked: HashMap<Slot, Instant>,
    wake: Option<Instant>,
}

struct Line {
    mid: Mid,
    video: bool,
    stream: Option<Stream>,
}

#[derive(Clone, Copy, PartialEq)]
struct Stream {
    from: ConnectionId,
    slot: Slot,
}

enum Action {
    On(Stream),
    Forward(Stream, Box<MediaData>),
    Keyframe(Stream, KeyframeRequestKind),
}

impl Sfu {
    /// `address` is where the SFU receives UDP, and the candidate it lists.
    pub fn new(address: SocketAddr) -> Self {
        Self {
            address,
            members: HashMap::new(),
        }
    }

    /// An offer that cannot be read, or that does not start with the four
    /// sending lines of SPEC.md §3.3, is ignored.
    pub fn offer(
        &mut self,
        id: ConnectionId,
        room: RoomId,
        peer: PeerId,
        sdp: &str,
        now: Instant,
    ) -> Vec<Output> {
        let mut out = Vec::new();
        let Ok(offer) = SdpOffer::from_sdp_string(sdp) else {
            return out;
        };
        let lines = media_lines(sdp);
        let slots_match = lines.len() >= 4
            && lines[..4]
                .iter()
                .zip(Slot::ALL)
                .all(|((_, video), slot)| *video == slot.is_video());
        if !slots_match {
            return out;
        }
        let address = self.address;
        let member = self.members.entry(id).or_insert_with(|| {
            let mut rtc = Rtc::builder()
                .set_ice_lite(true)
                .clear_codecs()
                .enable_vp8(true)
                .enable_opus(true, false)
                .build(now);
            rtc.add_local_candidate(Candidate::host(address, "udp").expect("a host candidate"));
            Member {
                room,
                peer,
                rtc,
                sending: Vec::new(),
                lines: Vec::new(),
                on: HashSet::new(),
                asked: false,
                keyframe_asked: HashMap::new(),
                wake: None,
            }
        });
        let Ok(answer) = member.rtc.sdp_api().accept_offer(offer) else {
            return out;
        };
        member.sending = lines[..4].iter().map(|(mid, _)| *mid).collect();
        let old: HashMap<Mid, Option<Stream>> = member
            .lines
            .drain(..)
            .map(|line| (line.mid, line.stream))
            .collect();
        member.lines = lines[4..]
            .iter()
            .map(|&(mid, video)| Line {
                mid,
                video,
                stream: old.get(&mid).copied().flatten(),
            })
            .collect();
        member.asked = false;

        let started = self.assign(id);
        let member = &self.members[&id];
        let tracks = member
            .lines
            .iter()
            .filter_map(|line| {
                let stream = line.stream?;
                Some(Track {
                    mid: line.mid.to_string(),
                    peer: self.members[&stream.from].peer,
                    slot: stream.slot,
                })
            })
            .collect();
        out.push(Output::Send(
            id,
            ServerMessage::SfuAnswer {
                sdp: answer.to_sdp_string(),
                tracks,
            },
        ));
        let mut touched = VecDeque::from([id]);
        for stream in started {
            if stream.slot.is_video() {
                self.ask_keyframe(stream, KeyframeRequestKind::Pli, now, &mut touched);
            }
        }
        self.renegotiate_if_needed(id, &mut out);
        self.poll(touched, now, &mut out);
        out
    }

    pub fn gone(&mut self, id: ConnectionId) {
        if let Some(mut member) = self.members.remove(&id) {
            member.rtc.disconnect();
        }
    }

    /// A datagram that belongs to no member is dropped.
    pub fn receive(&mut self, source: SocketAddr, data: &[u8], now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        let Ok(contents) = data.try_into() else {
            return out;
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination: self.address,
                contents,
            },
        );
        let Some((&id, member)) = self
            .members
            .iter_mut()
            .find(|(_, member)| member.rtc.accepts(&input))
        else {
            return out;
        };
        if member.rtc.handle_input(input).is_err() {
            member.rtc.disconnect();
        }
        self.poll(VecDeque::from([id]), now, &mut out);
        out
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        let mut due = VecDeque::new();
        for (&id, member) in &mut self.members {
            if member.wake.is_some_and(|wake| wake <= now) {
                let _ = member.rtc.handle_input(Input::Timeout(now));
                due.push_back(id);
            }
        }
        self.poll(due, now, &mut out);
        out
    }

    pub fn next_wake(&self) -> Option<Instant> {
        self.members.values().filter_map(|member| member.wake).min()
    }

    /// Gives every stream of the room that `id` has no line for a free line of
    /// its kind, and returns the streams that got one.
    fn assign(&mut self, id: ConnectionId) -> Vec<Stream> {
        let wanted = self.streams_for(id);
        let member = self.members.get_mut(&id).expect("the member exists");
        for line in &mut member.lines {
            if line.stream.is_some_and(|stream| !wanted.contains(&stream)) {
                line.stream = None;
            }
        }
        let mut started = Vec::new();
        for stream in wanted {
            if member.lines.iter().any(|line| line.stream == Some(stream)) {
                continue;
            }
            let free = member
                .lines
                .iter_mut()
                .find(|line| line.stream.is_none() && line.video == stream.slot.is_video());
            if let Some(line) = free {
                line.stream = Some(stream);
                started.push(stream);
            }
        }
        started
    }

    /// The streams that are on at the other members of `id`'s room.
    fn streams_for(&self, id: ConnectionId) -> Vec<Stream> {
        let room = self.members[&id].room;
        let mut streams: Vec<Stream> = self
            .members
            .iter()
            .filter(|&(&other, member)| other != id && member.room == room)
            .flat_map(|(&from, member)| member.on.iter().map(move |&slot| Stream { from, slot }))
            .collect();
        streams.sort_by_key(|stream| (stream.from, stream.slot as u8));
        streams
    }

    fn renegotiate_if_needed(&mut self, id: ConnectionId, out: &mut Vec<Output>) {
        let wanted = self.streams_for(id);
        let member = self.members.get_mut(&id).expect("the member exists");
        let missing = wanted
            .iter()
            .any(|stream| !member.lines.iter().any(|line| line.stream == Some(*stream)));
        if member.asked || !missing {
            return;
        }
        let count = |video: bool| {
            let streams = wanted.iter().filter(|s| s.slot.is_video() == video).count();
            let lines = member.lines.iter().filter(|l| l.video == video).count();
            streams.max(lines) as u16
        };
        member.asked = true;
        out.push(Output::Send(
            id,
            ServerMessage::SfuRenegotiate {
                video: count(true),
                audio: count(false),
            },
        ));
    }

    fn ask_keyframe(
        &mut self,
        stream: Stream,
        kind: KeyframeRequestKind,
        now: Instant,
        touched: &mut VecDeque<ConnectionId>,
    ) {
        let Some(member) = self.members.get_mut(&stream.from) else {
            return;
        };
        let recently = member
            .keyframe_asked
            .get(&stream.slot)
            .is_some_and(|at| now.saturating_duration_since(*at) < KEYFRAME_EVERY);
        if recently {
            return;
        }
        let mid = member.sending[stream.slot as usize];
        if let Some(mut writer) = member.rtc.writer(mid)
            && writer.request_keyframe(None, kind).is_ok()
        {
            member.keyframe_asked.insert(stream.slot, now);
            touched.push_back(stream.from);
        }
    }

    /// Drains the output of every touched member, and of every member its
    /// events touch in turn.
    fn poll(&mut self, mut touched: VecDeque<ConnectionId>, now: Instant, out: &mut Vec<Output>) {
        while let Some(id) = touched.pop_front() {
            let mut actions = Vec::new();
            let Some(member) = self.members.get_mut(&id) else {
                continue;
            };
            loop {
                match member.rtc.poll_output() {
                    Ok(RtcOutput::Transmit(transmit)) => out.push(Output::Transmit {
                        destination: transmit.destination,
                        contents: transmit.contents.to_vec(),
                    }),
                    Ok(RtcOutput::Timeout(wake)) => {
                        member.wake = Some(wake);
                        break;
                    }
                    Ok(RtcOutput::Event(event)) => member.on_event(id, event, &mut actions),
                    Err(_) => {
                        member.rtc.disconnect();
                        member.wake = None;
                        break;
                    }
                }
            }
            for action in actions {
                match action {
                    Action::On(stream) => {
                        let room = self.members[&id].room;
                        let others: Vec<ConnectionId> = self
                            .members
                            .iter()
                            .filter(|&(&other, member)| other != id && member.room == room)
                            .map(|(&other, _)| other)
                            .collect();
                        self.members.get_mut(&id).unwrap().on.insert(stream.slot);
                        for other in others {
                            self.renegotiate_if_needed(other, out);
                        }
                    }
                    Action::Forward(stream, data) => {
                        for (&other, member) in &mut self.members {
                            let Some(line) =
                                member.lines.iter().find(|line| line.stream == Some(stream))
                            else {
                                continue;
                            };
                            let Some(writer) = member.rtc.writer(line.mid) else {
                                continue;
                            };
                            let Some(pt) = writer.match_params(data.params) else {
                                continue;
                            };
                            if writer
                                .write(pt, data.network_time, data.time, data.data.clone())
                                .is_ok()
                            {
                                touched.push_back(other);
                            }
                        }
                    }
                    Action::Keyframe(stream, kind) => {
                        self.ask_keyframe(stream, kind, now, &mut touched);
                    }
                }
            }
        }
    }
}

impl Member {
    fn on_event(&mut self, id: ConnectionId, event: Event, actions: &mut Vec<Action>) {
        match event {
            Event::MediaData(data) => {
                let Some(index) = self.sending.iter().position(|mid| *mid == data.mid) else {
                    return;
                };
                let stream = Stream {
                    from: id,
                    slot: Slot::ALL[index],
                };
                if !self.on.contains(&stream.slot) {
                    actions.push(Action::On(stream));
                }
                if !data.contiguous && stream.slot.is_video() {
                    actions.push(Action::Keyframe(stream, KeyframeRequestKind::Pli));
                }
                actions.push(Action::Forward(stream, Box::new(data)));
            }
            Event::KeyframeRequest(request) => {
                let stream = self
                    .lines
                    .iter()
                    .find(|line| line.mid == request.mid)
                    .and_then(|line| line.stream);
                if let Some(stream) = stream {
                    actions.push(Action::Keyframe(stream, request.kind));
                }
            }
            _ => {}
        }
    }
}

/// The media lines of an SDP, in order, as their mid and whether they are
/// video.
fn media_lines(sdp: &str) -> Vec<(Mid, bool)> {
    let mut lines = Vec::new();
    let mut video = None;
    for line in sdp.lines() {
        if let Some(rest) = line.strip_prefix("m=") {
            video = match rest.split(' ').next() {
                Some("video") => Some(true),
                Some("audio") => Some(false),
                _ => None,
            };
        } else if let (Some(mid), Some(is_video)) = (line.strip_prefix("a=mid:"), video) {
            lines.push((Mid::from(mid.trim()), is_video));
            video = None;
        }
    }
    lines
}
