//! How many people the SFU carries, by who sends: `cargo bench --bench media`,
//! with names of scenarios to run only those.
//!
//! str0m stands in for the browsers, over real UDP on this machine. Every
//! frame carries the time it was sent. A machine that runs both sides tells
//! when the server's one media task is full, not what a network adds.

mod common;

use blindrtc_wire::{ClientMessage, Mode, ServerMessage, Slot, decode, encode};
use common::Server;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output as RtcOutput, Rtc};
use tokio::net::{TcpStream, UdpSocket};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

struct Scenario {
    name: &'static str,
    people: usize,
    cameras: usize,
    mics: usize,
}

const SCENARIOS: &[Scenario] = &[
    scenario("presenter", 100, 1, 0),
    scenario("questions", 100, 1, 5),
    scenario("meeting", 10, 10, 10),
    scenario("panel", 100, 5, 5),
];

const fn scenario(name: &'static str, people: usize, cameras: usize, mics: usize) -> Scenario {
    Scenario {
        name,
        people,
        cameras,
        mics,
    }
}

/// 30 frames of 4167 bytes a second: 1 Mbps.
const CAMERA_EVERY: Duration = Duration::from_micros(33_333);
const CAMERA_BYTES: usize = 4167;
/// 50 frames of 100 bytes a second: 40 kbps.
const MIC_EVERY: Duration = Duration::from_millis(20);
const MIC_BYTES: usize = 100;

const MEASURE: Duration = Duration::from_secs(10);
/// A frame later than this counts as lost.
const LATE: Duration = Duration::from_secs(1);
const GIVE_UP: Duration = Duration::from_secs(40);

/// A VP8 key frame's first bytes, so a reader can start with any frame.
const KEY_FRAME: [u8; 10] = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
const STAMP: usize = KEY_FRAME.len();
const HEADER: usize = STAMP + 12;

fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

#[derive(Default)]
struct Shared {
    connected: AtomicUsize,
    /// Pairs of a sender's stream and a receiver that got a frame of it.
    pairs: AtomicUsize,
    sending: AtomicBool,
    stop: AtomicBool,
    /// Frames sent in the measured time, times those who should get them.
    from: AtomicU64,
    until: AtomicU64,
    expected: AtomicU64,
    latencies: Mutex<Vec<u32>>,
    /// Longest time a sender was behind its own schedule: above some tens of
    /// milliseconds the clients, not the server, are the limit.
    behind: AtomicU64,
}

impl Shared {
    fn measured(&self, stamp: u64) -> bool {
        let from = self.from.load(Ordering::Relaxed);
        from != 0 && stamp >= from && stamp < self.until.load(Ordering::Relaxed)
    }
}

struct Member {
    index: usize,
    people: usize,
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    udp: UdpSocket,
    address: SocketAddr,
    rtc: Rtc,
    pending: Option<SdpPendingOffer>,
    sending: Vec<Mid>,
    receiving: Vec<MediaKind>,
    seen: HashSet<(u32, bool)>,
    latencies: Vec<u32>,
    connected: bool,
    shared: Arc<Shared>,
}

/// One stream a member sends.
struct Sender {
    slot: Slot,
    every: Duration,
    bytes: usize,
    next: Instant,
    sent: u64,
}

impl Member {
    async fn enter(url: &str, index: usize, people: usize, shared: Arc<Shared>) -> Self {
        let (socket, _) = connect_async(url).await.unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = udp.local_addr().unwrap();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_vp8(true)
            .enable_opus(true, false)
            .build(Instant::now());
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        let mut change = rtc.sdp_api();
        let sending = Slot::ALL
            .iter()
            .map(|slot| {
                change.add_media(kind(slot.is_video()), Direction::SendOnly, None, None, None)
            })
            .collect();
        let (offer, pending) = change.apply().unwrap();
        let mut member = Self {
            index,
            people,
            socket,
            udp,
            address,
            rtc,
            pending: Some(pending),
            sending,
            receiving: Vec::new(),
            seen: HashSet::new(),
            latencies: Vec::new(),
            connected: false,
            shared,
        };
        let (room, mode) = ([1; 16], Mode::SFU);
        member.say(ClientMessage::Hello { v: 1 }).await;
        member
            .say(if index == 0 {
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
        // The others may join only once the room exists.
        loop {
            match member.socket.next().await {
                Some(Ok(Message::Binary(bytes))) => match decode(&bytes).unwrap() {
                    ServerMessage::Entered { .. } => break,
                    message => member.on_message(message).await,
                },
                Some(Ok(_)) => {}
                _ => panic!("the server closed the connection of member {index}"),
            }
        }
        let sdp = offer.to_sdp_string();
        member.say(ClientMessage::SfuOffer { sdp }).await;
        member
    }

    async fn say(&mut self, message: ClientMessage) {
        let message = Message::Binary(encode(&message).into());
        let _ = self.socket.send(message).await;
    }

    async fn run(mut self, camera: bool, mic: bool) {
        let mut senders = Vec::new();
        // Spread over one frame time, as people who do not know of each other.
        let start = Instant::now() + CAMERA_EVERY * self.index as u32 / self.people as u32;
        for (on, slot, every, bytes) in [
            (camera, Slot::Camera, CAMERA_EVERY, CAMERA_BYTES),
            (mic, Slot::Mic, MIC_EVERY, MIC_BYTES),
        ] {
            if on {
                senders.push(Sender {
                    slot,
                    every,
                    bytes,
                    next: start,
                    sent: 0,
                });
            }
        }
        let mut buffer = vec![0; 2048];
        while !self.shared.stop.load(Ordering::Relaxed) {
            let sending = self.shared.sending.load(Ordering::Relaxed);
            if sending {
                for sender in &mut senders {
                    self.send_due(sender);
                }
            }
            let wake = self.drain().await;
            let next = senders.iter().map(|sender| sender.next).min();
            let wake = match next {
                Some(next) if sending => next.min(wake),
                _ => wake,
            };
            let wake = wake.min(Instant::now() + Duration::from_millis(100));
            tokio::select! {
                biased;
                received = self.udp.recv_from(&mut buffer) => {
                    let Ok((length, source)) = received else { continue };
                    self.datagram(&buffer[..length], source);
                    // Take what is there before asking str0m again.
                    for _ in 0..32 {
                        let Ok((length, source)) = self.udp.try_recv_from(&mut buffer) else { break };
                        self.datagram(&buffer[..length], source);
                    }
                }
                message = self.socket.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        let message = decode(&bytes).unwrap();
                        self.on_message(message).await;
                    }
                    Some(Ok(_)) => {}
                    _ => panic!("the server closed the connection of member {}", self.index),
                },
                _ = tokio::time::sleep_until(wake.into()) => {
                    self.rtc.handle_input(Input::Timeout(Instant::now())).unwrap();
                }
            }
        }
        self.shared
            .latencies
            .lock()
            .unwrap()
            .append(&mut self.latencies);
    }

    fn send_due(&mut self, sender: &mut Sender) {
        let now = Instant::now();
        if now < sender.next {
            return;
        }
        let behind = (now - sender.next).as_micros() as u64;
        // The first frames wait for the start; they are not late.
        if sender.sent > 0 {
            self.shared.behind.fetch_max(behind, Ordering::Relaxed);
        }
        if behind > 1_000_000 {
            sender.next = now;
        }
        sender.next += sender.every;
        let stamp = clock();
        let mut frame = Vec::with_capacity(sender.bytes);
        frame.extend(KEY_FRAME);
        frame.extend(stamp.to_be_bytes());
        frame.extend((self.index as u32).to_be_bytes());
        frame.resize(sender.bytes, 0xa5);
        let (codec, frequency) = match sender.slot.is_video() {
            true => (Codec::Vp8, Frequency::NINETY_KHZ),
            false => (Codec::Opus, Frequency::FORTY_EIGHT_KHZ),
        };
        let Some(writer) = self.rtc.writer(self.sending[sender.slot as usize]) else {
            return;
        };
        let pt = writer
            .payload_params()
            .find(|params| params.spec().codec == codec)
            .unwrap()
            .pt();
        let ticks =
            sender.sent * frequency.get() as u64 * sender.every.as_micros() as u64 / 1_000_000;
        let time = MediaTime::new(ticks, frequency);
        if writer.write(pt, now, time, frame).is_ok() && self.shared.measured(stamp) {
            self.shared
                .expected
                .fetch_add(self.people as u64 - 1, Ordering::Relaxed);
        }
        sender.sent += 1;
    }

    /// Sends all that str0m has to send, and says when it wants to be asked
    /// again.
    async fn drain(&mut self) -> Instant {
        loop {
            match self.rtc.poll_output().unwrap() {
                RtcOutput::Transmit(transmit) => {
                    let _ = self
                        .udp
                        .send_to(&transmit.contents, transmit.destination)
                        .await;
                }
                RtcOutput::Timeout(wake) => break wake,
                RtcOutput::Event(Event::MediaData(data)) => self.frame(&data.data),
                RtcOutput::Event(_) => {}
            }
            if !self.connected && self.rtc.is_connected() {
                self.connected = true;
                self.shared.connected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn frame(&mut self, frame: &[u8]) {
        if frame.len() < HEADER {
            return;
        }
        let now = clock();
        let stamp = u64::from_be_bytes(frame[STAMP..STAMP + 8].try_into().unwrap());
        let from = u32::from_be_bytes(frame[STAMP + 8..HEADER].try_into().unwrap());
        if self.seen.insert((from, frame.len() == MIC_BYTES)) {
            self.shared.pairs.fetch_add(1, Ordering::Relaxed);
        }
        if self.shared.measured(stamp) {
            self.latencies.push((now - stamp) as u32);
        }
    }

    fn datagram(&mut self, data: &[u8], source: SocketAddr) {
        let Ok(contents) = data.try_into() else {
            return;
        };
        let received = Receive {
            proto: Protocol::Udp,
            source,
            destination: self.address,
            contents,
        };
        self.rtc
            .handle_input(Input::Receive(Instant::now(), received))
            .unwrap();
    }

    async fn on_message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::SfuAnswer { sdp, .. } => {
                let answer = SdpAnswer::from_sdp_string(&sdp).unwrap();
                let pending = self.pending.take().unwrap();
                self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
            }
            ServerMessage::SfuRenegotiate { video, audio } => {
                let mut change = self.rtc.sdp_api();
                for (is_video, wanted) in [(true, video), (false, audio)] {
                    let kind = kind(is_video);
                    let have = self.receiving.iter().filter(|k| **k == kind).count();
                    for _ in have..wanted as usize {
                        change.add_media(kind, Direction::RecvOnly, None, None, None);
                        self.receiving.push(kind);
                    }
                }
                let (offer, pending) = change.apply().expect("it asks only for more lines");
                self.pending = Some(pending);
                let sdp = offer.to_sdp_string();
                self.say(ClientMessage::SfuOffer { sdp }).await;
            }
            ServerMessage::Error { code } => panic!("the server answered {code:?}"),
            _ => {}
        }
    }
}

fn kind(video: bool) -> MediaKind {
    if video {
        MediaKind::Video
    } else {
        MediaKind::Audio
    }
}

async fn reaches(counter: &AtomicUsize, goal: usize) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() < GIVE_UP {
        if counter.load(Ordering::Relaxed) >= goal {
            return Some(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    None
}

fn seconds(time: Option<Duration>) -> String {
    time.map_or("never".to_owned(), |time| {
        format!("{:.1} s", time.as_secs_f64())
    })
}

async fn run(scenario: &Scenario) {
    let server = Server::start().await;
    let shared = Arc::new(Shared::default());
    let mut tasks = Vec::new();
    for index in 0..scenario.people {
        let member = Member::enter(&server.url, index, scenario.people, shared.clone()).await;
        let (camera, mic) = (index < scenario.cameras, index < scenario.mics);
        tasks.push(tokio::spawn(member.run(camera, mic)));
    }
    let connected = reaches(&shared.connected, scenario.people).await;
    shared.sending.store(true, Ordering::Relaxed);
    let pairs = (scenario.cameras + scenario.mics) * (scenario.people - 1);
    let everyone_sees = reaches(&shared.pairs, pairs).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    shared.behind.store(0, Ordering::Relaxed);
    let (from, cpu) = (clock().max(1), server.cpu());
    shared
        .until
        .store(from + MEASURE.as_micros() as u64, Ordering::Relaxed);
    shared.from.store(from, Ordering::Relaxed);
    tokio::time::sleep(MEASURE).await;
    let cpu = (server.cpu() - cpu).as_secs_f64() / MEASURE.as_secs_f64();
    let memory = server.memory_mib();
    let behind = shared.behind.load(Ordering::Relaxed);
    tokio::time::sleep(LATE).await;
    shared.stop.store(true, Ordering::Relaxed);
    let mut died = 0;
    for task in tasks {
        died += usize::from(task.await.is_err());
    }

    let mut latencies = std::mem::take(&mut *shared.latencies.lock().unwrap());
    latencies.retain(|latency| *latency <= LATE.as_micros() as u32);
    latencies.sort_unstable();
    let at = |part: f64| match latencies.len() {
        0 => "-".to_owned(),
        length => {
            let index = ((length - 1) as f64 * part) as usize;
            format!("{:.1}", f64::from(latencies[index]) / 1000.0)
        }
    };
    let expected = shared.expected.load(Ordering::Relaxed);
    let lost = match expected {
        0 => "-".to_owned(),
        _ => format!(
            "{:.2}%",
            (100.0 - 100.0 * latencies.len() as f64 / expected as f64).max(0.0)
        ),
    };
    let out = (scenario.people - 1) as f64 * scenario_mbps(scenario);
    println!(
        "{:10} | {:3} / {:3} / {:3} | {:>7} | {:>7} ({}/{}) | {out:6.0} | {:4.0}% | {memory:4} | {lost:>7} | {:>6} / {:>6} / {:>6} | {:6.1}{}",
        scenario.name,
        scenario.people,
        scenario.cameras,
        scenario.mics,
        seconds(connected),
        seconds(everyone_sees),
        shared.pairs.load(Ordering::Relaxed),
        pairs,
        cpu * 100.0,
        at(0.5),
        at(0.95),
        at(0.99),
        behind as f64 / 1000.0,
        if died > 0 {
            format!(" | {died} members died")
        } else {
            String::new()
        },
    );
}

/// What the senders send together, payload only.
fn scenario_mbps(scenario: &Scenario) -> f64 {
    let mbps = |bytes: usize, every: Duration| bytes as f64 * 8.0 / every.as_secs_f64() / 1e6;
    scenario.cameras as f64 * mbps(CAMERA_BYTES, CAMERA_EVERY)
        + scenario.mics as f64 * mbps(MIC_BYTES, MIC_EVERY)
}

#[tokio::main]
async fn main() {
    let wanted: Vec<String> = std::env::args()
        .skip(1)
        .filter(|argument| !argument.starts_with("--"))
        .collect();
    clock();
    println!(
        "scenario   | people/cam/mic  | connect | all see all    | Mbps out | CPU | MiB | lost | ms p50 / p95 / p99 | clients behind ms"
    );
    for scenario in SCENARIOS {
        if wanted.is_empty() || wanted.iter().any(|name| name == scenario.name) {
            run(scenario).await;
        }
    }
}
