//! Media through the real server: str0m stands in for the browsers, over a real
//! WebSocket and real UDP.

use blindrtc_server::relay::Config;
use blindrtc_wire::{ClientMessage, Mode, PeerId, ServerMessage, Slot, Track, decode, encode};
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output as RtcOutput, Rtc};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    let media = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = media.local_addr().unwrap();
    tokio::spawn(blindrtc_server::serve(
        listener,
        media,
        address,
        Config::default(),
    ));
    url
}

struct Member {
    socket: Socket,
    udp: UdpSocket,
    address: SocketAddr,
    rtc: Rtc,
    pending: Option<SdpPendingOffer>,
    sending: Vec<Mid>,
    receiving: Vec<(Mid, MediaKind)>,
    tracks: Vec<Track>,
    peer: Option<PeerId>,
    frames: Vec<(Mid, Vec<u8>)>,
    sent: u32,
}

impl Member {
    async fn enter(url: &str, create: bool) -> Self {
        let (socket, _) = connect_async(url).await.unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = udp.local_addr().unwrap();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_vp8(true)
            .enable_opus(true, false)
            .build(Instant::now());
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        let mut member = Self {
            socket,
            udp,
            address,
            rtc,
            pending: None,
            sending: Vec::new(),
            receiving: Vec::new(),
            tracks: Vec::new(),
            peer: None,
            frames: Vec::new(),
            sent: 0,
        };
        member.say(ClientMessage::Hello { v: 1 }).await;
        let room = [1; 16];
        let mode = Mode::SFU;
        member
            .say(if create {
                ClientMessage::Create {
                    room,
                    mode,
                    password: String::new(),
                }
            } else {
                ClientMessage::Join {
                    room,
                    mode,
                    replaces: None,
                    after: None,
                }
            })
            .await;
        let mut change = member.rtc.sdp_api();
        member.sending = Slot::ALL
            .iter()
            .map(|slot| {
                let kind = if slot.is_video() {
                    MediaKind::Video
                } else {
                    MediaKind::Audio
                };
                change.add_media(kind, Direction::SendOnly, None, None, None)
            })
            .collect();
        let (offer, pending) = change.apply().unwrap();
        member.pending = Some(pending);
        let sdp = offer.to_sdp_string();
        member.say(ClientMessage::SfuOffer { sdp }).await;
        member
    }

    async fn say(&mut self, message: ClientMessage) {
        let message = Message::Binary(encode(&message).into());
        self.socket.send(message).await.unwrap();
    }

    fn send(&mut self, slot: Slot) -> Vec<u8> {
        self.sent += 1;
        let mut frame = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
        frame.extend((0..3000u32).map(|i| (i * 7 + self.sent) as u8));
        let writer = self.rtc.writer(self.sending[slot as usize]).unwrap();
        let pt = writer
            .payload_params()
            .find(|params| params.spec().codec == Codec::Vp8)
            .unwrap()
            .pt();
        let time = MediaTime::new(u64::from(self.sent) * 3000, Frequency::NINETY_KHZ);
        writer
            .write(pt, Instant::now(), time, frame.clone())
            .unwrap();
        frame
    }

    /// Sends what str0m has to send, then takes one datagram or message, or
    /// waits at most 5 ms.
    async fn step(&mut self) {
        loop {
            match self.rtc.poll_output().unwrap() {
                RtcOutput::Transmit(transmit) => {
                    let _ = self
                        .udp
                        .send_to(&transmit.contents, transmit.destination)
                        .await;
                }
                RtcOutput::Timeout(_) => break,
                RtcOutput::Event(Event::MediaData(data)) => {
                    self.frames.push((data.mid, data.data.to_vec()));
                }
                RtcOutput::Event(_) => {}
            }
        }
        let mut buffer = vec![0; 2048];
        tokio::select! {
            received = self.udp.recv_from(&mut buffer) => {
                if let Ok((length, source)) = received {
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: self.address,
                            contents: buffer[..length].try_into().unwrap(),
                        },
                    );
                    self.rtc.handle_input(input).unwrap();
                }
            }
            message = self.socket.next() => {
                if let Some(Ok(Message::Binary(bytes))) = message {
                    let message = decode(&bytes).unwrap();
                    self.on_message(message).await;
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
        self.rtc
            .handle_input(Input::Timeout(Instant::now()))
            .unwrap();
    }

    async fn on_message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Entered { peer, .. } => self.peer = Some(peer),
            ServerMessage::SfuAnswer { sdp, tracks } => {
                let answer = SdpAnswer::from_sdp_string(&sdp).unwrap();
                let pending = self.pending.take().unwrap();
                self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
                self.tracks = tracks;
            }
            ServerMessage::SfuRenegotiate { video, audio } => {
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
                let sdp = offer.to_sdp_string();
                self.say(ClientMessage::SfuOffer { sdp }).await;
            }
            _ => {}
        }
    }

    fn line_for(&self, peer: PeerId, slot: Slot) -> Option<Mid> {
        self.tracks
            .iter()
            .find(|track| track.peer == peer && track.slot == slot)
            .map(|track| Mid::from(track.mid.as_str()))
    }
}

async fn settle(members: &mut [&mut Member], done: impl Fn(&[&mut Member]) -> bool) {
    timeout(Duration::from_secs(20), async {
        while !done(members) {
            for member in members.iter_mut() {
                member.step().await;
            }
        }
    })
    .await
    .expect("the members settled");
}

#[tokio::test]
async fn bobs_camera_reaches_alice_through_the_server_unchanged() {
    let url = server().await;
    let mut alice = Member::enter(&url, true).await;
    let mut bob = Member::enter(&url, false).await;
    settle(&mut [&mut alice, &mut bob], |m| {
        m.iter().all(|member| member.rtc.is_connected())
    })
    .await;

    let bob_peer = bob.peer.unwrap();
    bob.send(Slot::Camera);
    settle(&mut [&mut alice, &mut bob], |m| {
        m[0].line_for(bob_peer, Slot::Camera).is_some()
    })
    .await;
    let line = alice.line_for(bob_peer, Slot::Camera).unwrap();

    let frame = bob.send(Slot::Camera);
    settle(&mut [&mut alice, &mut bob], |m| {
        m[0].frames
            .iter()
            .any(|(mid, data)| *mid == line && *data == frame)
    })
    .await;
}

#[tokio::test]
async fn when_bob_leaves_carols_camera_takes_his_line_at_alice() {
    let url = server().await;
    let mut alice = Member::enter(&url, true).await;
    let mut bob = Member::enter(&url, false).await;
    settle(&mut [&mut alice, &mut bob], |m| {
        m.iter().all(|member| member.rtc.is_connected())
    })
    .await;
    let bob_peer = bob.peer.unwrap();
    bob.send(Slot::Camera);
    settle(&mut [&mut alice, &mut bob], |m| {
        m[0].line_for(bob_peer, Slot::Camera).is_some()
    })
    .await;
    let line = alice.line_for(bob_peer, Slot::Camera).unwrap();

    bob.socket.close(None).await.unwrap();
    drop(bob);
    let mut carol = Member::enter(&url, false).await;
    settle(&mut [&mut alice, &mut carol], |m| m[1].rtc.is_connected()).await;
    let carol_peer = carol.peer.unwrap();
    carol.send(Slot::Camera);
    settle(&mut [&mut alice, &mut carol], |m| {
        m[0].line_for(carol_peer, Slot::Camera).is_some()
    })
    .await;
    assert_eq!(alice.line_for(carol_peer, Slot::Camera), Some(line));
    assert_eq!(alice.receiving.len(), 1, "no new line");

    let frame = carol.send(Slot::Camera);
    settle(&mut [&mut alice, &mut carol], |m| {
        m[0].frames
            .iter()
            .any(|(mid, data)| *mid == line && *data == frame)
    })
    .await;
}
