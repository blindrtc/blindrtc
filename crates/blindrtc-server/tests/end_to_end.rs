//! The core's rooms through the real server, over real WebSockets.

use blindrtc_core::link::Mode;
use blindrtc_core::room::{Event, Input, Output, Room};
use blindrtc_core::wire::{ClientMessage, ErrorCode, ServerMessage, decode, encode};
use blindrtc_server::relay::Config;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    let media = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = media.local_addr().unwrap();
    tokio::spawn(blindrtc_server::serve(
        listener,
        media,
        address,
        Config::default(),
    ));
    url
}

struct Client {
    room: Room,
    socket: Socket,
    events: Vec<Event>,
    saved: Option<String>,
    start: Instant,
}

impl Client {
    async fn start(url: &str, (room, outputs): (Room, Vec<Output>)) -> Self {
        let (socket, _) = connect_async(url).await.unwrap();
        let mut client = Self {
            room,
            socket,
            events: Vec::new(),
            saved: None,
            start: Instant::now(),
        };
        client.carry_out(outputs).await;
        client
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    async fn input(&mut self, input: Input) {
        let outputs = self.room.handle(input, self.now());
        self.carry_out(outputs).await;
    }

    async fn carry_out(&mut self, outputs: Vec<Output>) {
        for output in outputs {
            match output {
                Output::Send(message) => {
                    let message = Message::Binary(encode(&message).into());
                    let _ = self.socket.send(message).await;
                }
                Output::Close => {
                    let _ = self.socket.close(None).await;
                }
                Output::Save(saved) => self.saved = Some(saved),
                Output::Forget => self.saved = None,
                Output::Event(event) => self.events.push(event),
                Output::Media(_) | Output::IceServers(_) | Output::Reconnect => {}
            }
        }
    }

    /// Takes what arrives within `wait`, and ticks when a deadline passed.
    async fn poll(&mut self, wait: Duration) {
        if self.room.next_deadline().is_some_and(|at| at <= self.now()) {
            self.input(Input::Tick).await;
        }
        if let Ok(Some(Ok(Message::Binary(bytes)))) = timeout(wait, self.socket.next()).await {
            let message = decode(&bytes).unwrap();
            self.input(Input::Server(message)).await;
        }
    }

    fn members(&self) -> Option<usize> {
        self.events.iter().rev().find_map(|event| match event {
            Event::Epoch(epoch) => Some(epoch.members.len()),
            _ => None,
        })
    }

    fn safety_code(&self) -> Option<&str> {
        self.events.iter().rev().find_map(|event| match event {
            Event::Epoch(epoch) => Some(epoch.safety_code.as_str()),
            _ => None,
        })
    }

    fn take_knock(&mut self) -> Option<Vec<u8>> {
        let index = self
            .events
            .iter()
            .position(|event| matches!(event, Event::Knock { .. }))?;
        match self.events.remove(index) {
            Event::Knock { applicant, .. } => Some(applicant),
            _ => unreachable!(),
        }
    }

    fn heard(&self, said: &str) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, Event::Chat { text, .. } if text == said))
    }
}

async fn settle(clients: &mut [&mut Client], done: impl Fn(&[&mut Client]) -> bool) {
    let give_up = Instant::now() + Duration::from_secs(20);
    while !done(clients) {
        assert!(Instant::now() < give_up, "the clients did not settle");
        for client in clients.iter_mut() {
            client.poll(Duration::from_millis(5)).await;
        }
    }
}

async fn alice_admits_bob(url: &str) -> (Client, Client) {
    let mut alice = Client::start(url, Room::create("alice", Mode::P2P, "")).await;
    settle(&mut [&mut alice], |c| c[0].members() == Some(1)).await;
    let link = alice.room.link().clone();
    let mut bob = Client::start(url, Room::join(link, "bob")).await;
    settle(&mut [&mut alice, &mut bob], |c| {
        c[0].events.iter().any(|e| matches!(e, Event::Knock { .. }))
    })
    .await;
    let applicant = alice.take_knock().unwrap();
    alice.input(Input::Admit(applicant)).await;
    settle(&mut [&mut alice, &mut bob], |c| {
        c[0].members() == Some(2) && c[1].members() == Some(2)
    })
    .await;
    (alice, bob)
}

#[tokio::test]
async fn bob_reloads_and_his_new_connection_replaces_the_old() {
    let url = server().await;
    let (mut alice, old_bob) = alice_admits_bob(&url).await;
    let saved = old_bob.saved.clone().unwrap();
    let mut bob = Client::start(&url, Room::restore(&saved).unwrap()).await;
    settle(&mut [&mut alice, &mut bob], |c| c[1].members() == Some(2)).await;
    bob.input(Input::Chat("back".to_owned())).await;
    settle(&mut [&mut alice, &mut bob], |c| c[0].heard("back")).await;
    drop(old_bob);
}

#[tokio::test]
async fn bob_loses_his_connection_and_comes_back() {
    let url = server().await;
    let (mut alice, mut bob) = alice_admits_bob(&url).await;
    let code = bob.safety_code().map(str::to_owned);
    // Dropped without a close, as by the network. Alice does not know yet.
    let (socket, _) = connect_async(&url).await.unwrap();
    bob.socket = socket;
    alice.input(Input::Chat("are you there?".to_owned())).await;
    bob.input(Input::Chat("into the void".to_owned())).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    bob.input(Input::Reconnected).await;

    settle(&mut [&mut alice, &mut bob], |c| {
        c[0].heard("into the void") && c[1].heard("are you there?")
    })
    .await;
    assert_eq!(alice.safety_code(), code.as_deref());
    assert_eq!(bob.safety_code(), code.as_deref());
}

#[tokio::test]
async fn a_message_over_its_limit_closes_the_connection() {
    let send = |data: Vec<u8>| encode(&ClientMessage::Send { to: None, data });
    let said = [vec![0x02], vec![0; 72 << 10]].concat();
    for too_large in [vec![0; (1 << 20) + 1], send(said)] {
        let url = server().await;
        let (mut socket, _) = connect_async(&url).await.unwrap();
        for first in [
            ClientMessage::Hello { v: 1 },
            ClientMessage::Create {
                room: [0; 16],
                mode: Mode::SFU,
                password: String::new(),
            },
        ] {
            let first = encode(&first);
            socket.send(Message::Binary(first.into())).await.unwrap();
        }
        let too_large = Message::Binary(too_large.into());
        socket.send(too_large).await.unwrap();
        let closed = timeout(Duration::from_secs(5), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Close(frame))) => break Some(frame),
                    Some(Ok(_)) => continue,
                    _ => break None,
                }
            }
        })
        .await
        .expect("the server closes the connection");
        assert_eq!(
            closed.flatten().map(|frame| u16::from(frame.code)),
            Some(1009)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_connection_silent_for_a_minute_is_closed() {
    let url = server().await;
    let (mut silent, _) = connect_async(&url).await.unwrap();
    let (mut answering, _) = connect_async(&url).await.unwrap();
    let start = Instant::now();
    let alive = Message::Binary(encode(&ServerMessage::Alive).into());
    let mut heard = 0;
    while start.elapsed() < Duration::from_secs(200) {
        // The paused clock would run ahead of the sockets, which are real.
        std::thread::sleep(Duration::from_millis(1));
        if let Ok(next) = timeout(Duration::from_secs(1), answering.next()).await {
            let message = next.expect("still open").unwrap();
            if message == alive {
                heard += 1;
            } else {
                assert!(matches!(message, Message::Ping(_)), "{message:?}");
            }
        }
    }
    assert!(heard >= 15, "told {heard} times that the server is there");
    let drained = timeout(Duration::from_secs(1), async {
        while let Some(Ok(_)) = silent.next().await {}
    })
    .await;
    assert!(drained.is_ok(), "the server closed the silent connection");
}

#[tokio::test]
async fn the_only_member_reloads_and_opens_the_room_again() {
    let url = server().await;
    let mut old_alice = Client::start(&url, Room::create("alice", Mode::P2P, "")).await;
    settle(&mut [&mut old_alice], |c| c[0].members() == Some(1)).await;
    let saved = old_alice.saved.clone().unwrap();

    let mut alice = Client::start(&url, Room::restore(&saved).unwrap()).await;
    settle(&mut [&mut alice], |c| c[0].members() == Some(1)).await;
    let link = alice.room.link().clone();
    let mut bob = Client::start(&url, Room::join(link, "bob")).await;
    settle(&mut [&mut alice, &mut bob], |c| {
        c[0].events.iter().any(|e| matches!(e, Event::Knock { .. }))
    })
    .await;
    let applicant = alice.take_knock().unwrap();
    alice.input(Input::Admit(applicant)).await;
    settle(&mut [&mut alice, &mut bob], |c| c[1].members() == Some(2)).await;
    drop(old_alice);
}

/// Left out silently, it would leave the server open to everyone.
#[test]
fn the_server_does_not_start_with_a_password_it_cannot_use() {
    use std::os::unix::ffi::OsStringExt;
    let long = "x".repeat(1025).into_bytes();
    for (password, why) in [
        (b"11 letters.".to_vec(), "is shorter than 12 characters"),
        (long, "is longer than 1024 bytes"),
        (b"not text: \xff\xfe".to_vec(), "is not UTF-8"),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_blindrtc-server"))
            .env("BLINDRTC_LISTEN", "nowhere")
            .env(
                "BLINDRTC_CREATE_PASSWORD",
                std::ffi::OsString::from_vec(password),
            )
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        let expected = format!("blindrtc-server: BLINDRTC_CREATE_PASSWORD {why}\n");
        assert!(said.starts_with(&expected), "{said}");
    }
}

/// The server hands a sender its own message too. Who says something and
/// closes at once is gone by then, and has still left on purpose.
#[tokio::test]
async fn who_leaves_right_after_a_message_holds_no_place() {
    let url = server().await;
    let (room, mode) = ([7; 16], Mode::SFU);
    let create = ClientMessage::Create {
        room,
        mode,
        password: String::new(),
    };
    let (mut leaving, _) = ask(&url, create).await;
    for _ in 0..20 {
        let (data, to) = (vec![0; 100], None);
        leaving
            .feed(frame(&ClientMessage::Send { data, to }))
            .await
            .unwrap();
    }
    leaving.close(None).await.unwrap();
    while let Some(Ok(_)) = leaving.next().await {}

    let (replaces, after) = (None, None);
    let join = ClientMessage::Join {
        room,
        mode,
        replaces,
        after,
    };
    let (_, answer) = ask(&url, join).await;
    let code = ErrorCode::NoRoom;
    assert_eq!(answer, ServerMessage::Error { code });
}

fn frame(message: &ClientMessage) -> Message {
    Message::Binary(encode(message).into())
}

/// Connects, says hello and then `message`, and takes the answer to it.
async fn ask(url: &str, message: ClientMessage) -> (Socket, ServerMessage) {
    let (mut socket, _) = connect_async(url).await.unwrap();
    socket
        .feed(frame(&ClientMessage::Hello { v: 1 }))
        .await
        .unwrap();
    socket.send(frame(&message)).await.unwrap();
    loop {
        if let Message::Binary(bytes) = socket.next().await.unwrap().unwrap() {
            match decode(&bytes).unwrap() {
                ServerMessage::Ready { .. } => {}
                answer => return (socket, answer),
            }
        }
    }
}

/// The status of `GET /room` for a room id.
async fn asked_for(url: &str, room: &str) -> u16 {
    let address = url.trim_start_matches("ws://").trim_end_matches('/');
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request =
        format!("GET /room HTTP/1.1\r\nHost: x\r\nRoom-Id: {room}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer.split(' ').nth(1).unwrap().parse().unwrap()
}

#[tokio::test]
async fn the_server_tells_whether_a_room_is_open() {
    let url = server().await;
    let mut alice = Client::start(&url, Room::create("alice", Mode::P2P, "")).await;
    let id = alice.room.link().room_id();
    let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
    while alice.members().is_none() {
        alice.poll(Duration::from_millis(50)).await;
    }
    assert_eq!(asked_for(&url, &id).await, 204);
    assert_eq!(asked_for(&url, &"0".repeat(32)).await, 404);
    assert_eq!(asked_for(&url, "no id").await, 404);

    alice.input(Input::Leave).await;
    let end = Instant::now() + Duration::from_secs(5);
    while asked_for(&url, &id).await == 204 {
        assert!(Instant::now() < end, "the room is still open");
        alice.poll(Duration::from_millis(50)).await;
    }
}
