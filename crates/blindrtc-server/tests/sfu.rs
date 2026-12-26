//! The SFU with str0m standing in for the browsers, on a network in memory.

use blindrtc_server::relay::ConnectionId;
use blindrtc_server::sfu::{Output, Sfu};
use blindrtc_wire::{PeerId, RoomId, ServerMessage, Slot, Track};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output as RtcOutput, Rtc};

const SFU: &str = "10.0.0.1:5000";

struct Member {
    id: ConnectionId,
    address: SocketAddr,
    rtc: Rtc,
    pending: Option<SdpPendingOffer>,
    sending: Vec<Mid>,
    receiving: Vec<(Mid, MediaKind)>,
    tracks: Vec<Track>,
    frames: Vec<(Mid, Vec<u8>)>,
    keyframe_requests: Vec<Mid>,
    renegotiations: Vec<(u16, u16)>,
    answers: Vec<String>,
    room: RoomId,
    peer: PeerId,
    sent: u32,
}

/// A name as an id of `N` bytes.
fn name_bytes<const N: usize>(name: &str) -> [u8; N] {
    let mut bytes = name.bytes();
    std::array::from_fn(|_| bytes.next().unwrap_or(0))
}

struct Net {
    sfu: Sfu,
    members: Vec<Member>,
    now: Instant,
    /// Nothing gets to this member or from it.
    cut_off: Option<usize>,
}

impl Net {
    fn new() -> Self {
        Self {
            sfu: Sfu::new(SFU.parse().unwrap()),
            members: Vec::new(),
            now: Instant::now(),
            cut_off: None,
        }
    }

    fn join(&mut self, room: &str, peer: &str) -> usize {
        let index = self.members.len();
        let address: SocketAddr = format!("10.0.1.{}:6000", index + 1).parse().unwrap();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_vp8(true)
            .enable_opus(true, false)
            .build(self.now);
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        let mut change = rtc.sdp_api();
        let sending = Slot::ALL
            .iter()
            .map(|slot| {
                let kind = if slot.is_video() {
                    MediaKind::Video
                } else {
                    MediaKind::Audio
                };
                change.add_media(kind, Direction::SendOnly, Some(peer.to_owned()), None, None)
            })
            .collect();
        let (offer, pending) = change.apply().unwrap();
        self.members.push(Member {
            id: index as ConnectionId + 100,
            address,
            rtc,
            pending: Some(pending),
            sending,
            receiving: Vec::new(),
            tracks: Vec::new(),
            frames: Vec::new(),
            keyframe_requests: Vec::new(),
            renegotiations: Vec::new(),
            answers: Vec::new(),
            room: name_bytes(room),
            peer: name_bytes(peer),
            sent: 0,
        });
        self.offer(index, offer.to_sdp_string());
        self.run(Duration::from_millis(500));
        assert!(self.members[index].rtc.is_connected(), "{peer} connected");
        index
    }

    fn offer(&mut self, index: usize, sdp: String) {
        let member = &self.members[index];
        let out = self
            .sfu
            .offer(member.id, member.room, member.peer, &sdp, self.now);
        self.deliver(out);
    }

    fn leave(&mut self, index: usize) {
        self.sfu.gone(self.members[index].id);
        self.members[index].rtc.disconnect();
    }

    /// Sends a frame on `slot`: a VP8 key frame header, then bytes standing in
    /// for SFrame ciphertext.
    fn send(&mut self, index: usize, slot: Slot) -> Vec<u8> {
        let member = &mut self.members[index];
        member.sent += 1;
        let (codec, frequency, frame) = if slot.is_video() {
            let mut frame = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
            frame.extend((0..3000u32).map(|i| (i * 7 + member.sent) as u8));
            (Codec::Vp8, Frequency::NINETY_KHZ, frame)
        } else {
            let frame = (0..120u32).map(|i| (i * 3 + member.sent) as u8).collect();
            (Codec::Opus, Frequency::FORTY_EIGHT_KHZ, frame)
        };
        let mid = member.sending[slot as usize];
        let writer = member.rtc.writer(mid).unwrap();
        let pt = writer
            .payload_params()
            .find(|params| params.spec().codec == codec)
            .unwrap()
            .pt();
        let time = MediaTime::new(u64::from(member.sent) * 3000, frequency);
        writer.write(pt, self.now, time, frame.clone()).unwrap();
        frame
    }

    fn deliver(&mut self, out: Vec<Output>) {
        let mut queue = VecDeque::from(out);
        while let Some(output) = queue.pop_front() {
            match output {
                Output::Send(id, message) => {
                    let index = self.members.iter().position(|m| m.id == id).unwrap();
                    if let Some(offer) = self.members[index].on_message(message) {
                        let member = &self.members[index];
                        queue.extend(self.sfu.offer(
                            member.id,
                            member.room,
                            member.peer,
                            &offer,
                            self.now,
                        ));
                    }
                }
                Output::Transmit {
                    destination,
                    contents,
                } => {
                    let at = |member: &Member| member.address == destination;
                    let index = self.members.iter().position(at);
                    let Some(index) = index.filter(|_| index != self.cut_off) else {
                        continue;
                    };
                    let member = &mut self.members[index];
                    let input = Input::Receive(
                        self.now,
                        Receive {
                            proto: Protocol::Udp,
                            source: SFU.parse().unwrap(),
                            destination,
                            contents: contents.as_slice().try_into().unwrap(),
                        },
                    );
                    if member.rtc.is_alive() {
                        member.rtc.handle_input(input).unwrap();
                    }
                }
            }
        }
    }

    /// Moves time forward in steps of 5 ms, delivering every datagram.
    fn run(&mut self, duration: Duration) {
        let end = self.now + duration;
        while self.now < end {
            self.now += Duration::from_millis(5);
            let out = self.sfu.tick(self.now);
            self.deliver(out);
            for index in 0..self.members.len() {
                if !self.members[index].rtc.is_alive() {
                    continue;
                }
                self.members[index]
                    .rtc
                    .handle_input(Input::Timeout(self.now))
                    .unwrap();
                loop {
                    let member = &mut self.members[index];
                    match member.rtc.poll_output().unwrap() {
                        RtcOutput::Timeout(_) => break,
                        RtcOutput::Transmit(_) if self.cut_off == Some(index) => {}
                        RtcOutput::Transmit(transmit) => {
                            let (source, contents) = (member.address, transmit.contents.to_vec());
                            let out = self.sfu.receive(source, &contents, self.now);
                            self.deliver(out);
                        }
                        RtcOutput::Event(event) => member.on_event(event),
                    }
                }
            }
        }
    }
}

impl Member {
    /// Answers `sfu_renegotiate` with a new offer, as SPEC.md §3.6 says.
    fn on_message(&mut self, message: ServerMessage) -> Option<String> {
        match message {
            ServerMessage::SfuAnswer { sdp, tracks } => {
                let answer = SdpAnswer::from_sdp_string(&sdp).unwrap();
                let pending = self.pending.take().unwrap();
                self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
                for track in &tracks {
                    let mid = Mid::from(track.mid.as_str());
                    let (_, kind) = self.receiving.iter().find(|(m, _)| *m == mid).unwrap();
                    assert_eq!(kind.is_video(), track.slot.is_video(), "{track:?}");
                }
                self.tracks = tracks;
                self.answers.push(sdp);
                None
            }
            ServerMessage::SfuRenegotiate { video, audio } => {
                self.renegotiations.push((video, audio));
                let mut change = self.rtc.sdp_api();
                for (kind, wanted) in [(MediaKind::Video, video), (MediaKind::Audio, audio)] {
                    let have = self.receiving.iter().filter(|(_, k)| *k == kind).count();
                    for _ in have..wanted as usize {
                        let mid = change.add_media(kind, Direction::RecvOnly, None, None, None);
                        self.receiving.push((mid, kind));
                    }
                }
                let (offer, pending) = change.apply().unwrap_or_else(|| {
                    let mut change = self.rtc.sdp_api();
                    change.ice_restart(true);
                    change.apply().unwrap()
                });
                self.pending = Some(pending);
                Some(offer.to_sdp_string())
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::MediaData(data) => self.frames.push((data.mid, data.data.to_vec())),
            Event::KeyframeRequest(request) => self.keyframe_requests.push(request.mid),
            _ => {}
        }
    }

    fn line_for(&self, peer: &str, slot: Slot) -> Option<Mid> {
        self.tracks
            .iter()
            .find(|track| track.peer == name_bytes(peer) && track.slot == slot)
            .map(|track| Mid::from(track.mid.as_str()))
    }

    fn received(&self, mid: Mid) -> Vec<&Vec<u8>> {
        self.frames
            .iter()
            .filter(|(m, _)| *m == mid)
            .map(|(_, frame)| frame)
            .collect()
    }
}

#[test]
fn the_answer_is_ice_lite_and_lists_the_sfus_candidate() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let answer = &net.members[alice].answers[0];
    assert!(answer.contains("a=ice-lite"), "{answer}");
    assert!(answer.contains("10.0.0.1 5000 typ host"), "{answer}");
    assert!(net.members[alice].tracks.is_empty());
}

#[test]
fn bob_receives_alices_camera_unchanged() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");

    net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(200));
    assert_eq!(net.members[bob].renegotiations, [(1, 0)]);
    let line = net.members[bob]
        .line_for("alice", Slot::Camera)
        .expect("a line carries alice's camera");

    let frame = net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(200));
    assert_eq!(net.members[bob].received(line).last(), Some(&&frame));
    assert!(net.members[alice].frames.is_empty(), "nothing comes back");
}

#[test]
fn audio_and_video_get_lines_of_their_own_kind() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");

    net.send(alice, Slot::Camera);
    net.send(alice, Slot::Mic);
    net.send(alice, Slot::ScreenAudio);
    net.run(Duration::from_millis(300));
    let member = &net.members[bob];
    assert_eq!(member.renegotiations.last(), Some(&(1, 2)));
    for slot in [Slot::Camera, Slot::Mic, Slot::ScreenAudio] {
        assert!(member.line_for("alice", slot).is_some(), "{slot:?}");
    }
    assert!(member.line_for("alice", Slot::Screen).is_none());

    let frame = net.send(alice, Slot::Mic);
    net.run(Duration::from_millis(200));
    let line = net.members[bob].line_for("alice", Slot::Mic).unwrap();
    assert_eq!(net.members[bob].received(line).last(), Some(&&frame));
}

#[test]
fn a_new_line_asks_the_sender_for_a_key_frame() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let camera = net.members[alice].sending[Slot::Camera as usize];
    let bob = net.join("r", "bob");
    net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(300));
    assert!(net.members[bob].line_for("alice", Slot::Camera).is_some());
    assert!(net.members[alice].keyframe_requests.contains(&camera));
}

#[test]
fn a_receivers_key_frame_request_reaches_the_sender() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let camera = net.members[alice].sending[Slot::Camera as usize];
    let bob = net.join("r", "bob");
    net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(300));
    let line = net.members[bob].line_for("alice", Slot::Camera).unwrap();
    net.send(alice, Slot::Camera);
    net.run(Duration::from_secs(2));
    net.members[alice].keyframe_requests.clear();

    let mut writer = net.members[bob].rtc.writer(line).unwrap();
    writer
        .request_keyframe(None, str0m::media::KeyframeRequestKind::Pli)
        .unwrap();
    net.run(Duration::from_millis(200));
    assert_eq!(net.members[alice].keyframe_requests, [camera]);
}

#[test]
fn a_line_whose_stream_is_gone_carries_the_next_one() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");
    net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(300));
    let line = net.members[bob].line_for("alice", Slot::Camera).unwrap();

    let carol = net.join("r", "carol");
    net.leave(alice);
    net.send(carol, Slot::Camera);
    net.run(Duration::from_millis(300));
    let member = &net.members[bob];
    assert_eq!(member.renegotiations.last(), Some(&(1, 0)), "no new line");
    assert_eq!(member.receiving.len(), 1);
    assert_eq!(member.line_for("carol", Slot::Camera), Some(line));
    assert_eq!(member.line_for("alice", Slot::Camera), None);

    let frame = net.send(carol, Slot::Camera);
    net.run(Duration::from_millis(200));
    assert_eq!(net.members[bob].received(line).last(), Some(&&frame));
}

#[test]
fn rooms_do_not_see_each_other() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");
    let dave = net.join("other", "dave");
    net.send(dave, Slot::Camera);
    net.send(dave, Slot::Mic);
    net.run(Duration::from_millis(300));
    for index in [alice, bob] {
        assert!(net.members[index].renegotiations.is_empty());
        assert!(net.members[index].frames.is_empty());
    }

    net.send(bob, Slot::Camera);
    net.run(Duration::from_millis(300));
    assert_eq!(net.members[alice].renegotiations, [(1, 0)]);
    let peers: Vec<PeerId> = net.members[alice]
        .tracks
        .iter()
        .map(|track| track.peer)
        .collect();
    assert_eq!(peers, [name_bytes("bob")]);
}

#[test]
fn a_video_stream_never_takes_a_free_audio_line() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");
    net.send(alice, Slot::Mic);
    net.run(Duration::from_millis(300));
    assert!(net.members[bob].line_for("alice", Slot::Mic).is_some());

    let carol = net.join("r", "carol");
    net.leave(alice);
    net.send(carol, Slot::Camera);
    net.run(Duration::from_millis(300));
    let member = &net.members[bob];
    assert_eq!(member.renegotiations.last(), Some(&(1, 1)));
    assert!(member.line_for("carol", Slot::Camera).is_some());
}

#[test]
fn an_offer_without_the_four_sending_lines_is_ignored() {
    let mut net = Net::new();
    let mut rtc = Rtc::builder().build(net.now);
    let mut change = rtc.sdp_api();
    change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
    let (offer, _) = change.apply().unwrap();
    let out = net.sfu.offer(
        1,
        name_bytes("r"),
        name_bytes("mallory"),
        &offer.to_sdp_string(),
        net.now,
    );
    assert!(out.is_empty());
    assert!(
        net.sfu
            .offer(
                1,
                name_bytes("r"),
                name_bytes("mallory"),
                "not sdp",
                net.now
            )
            .is_empty()
    );
}

/// SPEC.md §3.6: the member offers again with new ICE credentials.
#[test]
fn media_goes_on_after_a_members_network_failed_for_a_while() {
    let mut net = Net::new();
    let alice = net.join("r", "alice");
    let bob = net.join("r", "bob");
    net.send(alice, Slot::Camera);
    net.run(Duration::from_millis(200));
    let line = net.members[bob].line_for("alice", Slot::Camera).unwrap();

    for person in [alice, bob] {
        net.cut_off = Some(person);
        net.run(Duration::from_secs(40));
        assert!(!net.members[person].rtc.is_connected());
        net.cut_off = None;

        let member = &mut net.members[person];
        let mut change = member.rtc.sdp_api();
        change.ice_restart(true);
        let (offer, pending) = change.apply().unwrap();
        member.pending = Some(pending);
        net.offer(person, offer.to_sdp_string());
        net.run(Duration::from_millis(500));
        assert!(net.members[person].rtc.is_connected());

        let frame = net.send(alice, Slot::Camera);
        net.run(Duration::from_millis(200));
        assert_eq!(net.members[bob].received(line).last(), Some(&&frame));
    }
}
