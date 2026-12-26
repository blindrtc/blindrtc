//! What joining, reloading and losing the connection cost in a large room:
//! `cargo bench --bench rooms`, with a number of people (default 100).
//!
//! The core's rooms through the real server, over real WebSockets, no media.

mod common;

use blindrtc_core::link::{Link, Mode};
use blindrtc_core::room::{Event, Input, Output, Room};
use blindrtc_core::wire::{ServerMessage, decode, encode};
use common::Server;
use futures_util::{SinkExt, StreamExt};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const GIVE_UP: Duration = Duration::from_secs(60);
const QUIET_AT_MOST: Duration = Duration::from_secs(30);
/// As the SDK waits before its first try.
const RECONNECT: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
enum Order {
    /// The page reloads: only what was saved is left.
    Reload,
    /// The network drops the connection; the page stays.
    Drop,
}

#[derive(Default, Clone)]
struct Status {
    safety_code: Option<String>,
    members: usize,
    ended: bool,
}

#[derive(Default)]
struct Shared {
    status: Mutex<Vec<Status>>,
    /// Bytes of messages the server sent to the clients, and they to it.
    from_server: AtomicU64,
    to_server: AtomicU64,
    /// Connections the server closed on its own.
    closed: AtomicU64,
}

struct Client {
    index: usize,
    url: String,
    room: Room,
    socket: Option<Socket>,
    saved: Option<String>,
    /// Its group, which it still has if the server lets it go on.
    last: Status,
    /// Applicants the admin has yet to admit, one commit at a time.
    applicants: VecDeque<Vec<u8>>,
    start: Instant,
    shared: Arc<Shared>,
}

impl Client {
    async fn start(
        url: &str,
        index: usize,
        (room, outputs): (Room, Vec<Output>),
        shared: Arc<Shared>,
    ) -> Self {
        let (socket, _) = connect_async(url).await.unwrap();
        let mut client = Self {
            index,
            url: url.to_owned(),
            room,
            socket: Some(socket),
            saved: None,
            last: Status::default(),
            applicants: VecDeque::new(),
            start: Instant::now(),
            shared,
        };
        client.carry_out(outputs).await;
        client
    }

    async fn run(mut self, mut orders: mpsc::UnboundedReceiver<Order>) {
        loop {
            let now = self.start.elapsed().as_millis() as u64;
            let wait = self
                .room
                .next_deadline()
                .map_or(1000, |at| at.saturating_sub(now).min(1000));
            tokio::select! {
                order = orders.recv() => match order {
                    Some(order) => self.obey(order).await,
                    None => return,
                },
                message = self.socket.as_mut().expect("connected").next() => match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        self.shared.from_server.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        let message = decode(&bytes).unwrap();
                        if let ServerMessage::Entered { missed: Some(_), .. } = &message {
                            self.show(self.last.clone());
                        }
                        self.input(Input::Server(message)).await;
                    }
                    Some(Ok(_)) => {}
                    _ => {
                        self.shared.closed.fetch_add(1, Ordering::Relaxed);
                        self.obey(Order::Drop).await;
                    }
                },
                _ = tokio::time::sleep(Duration::from_millis(wait)) => {
                    let now = self.start.elapsed().as_millis() as u64;
                    if self.room.next_deadline().is_some_and(|at| at <= now) {
                        self.input(Input::Tick).await;
                    }
                }
            }
        }
    }

    async fn obey(&mut self, order: Order) {
        self.shared.status.lock().unwrap()[self.index] = Status::default();
        // Gone without a WebSocket close, as when the network fails.
        self.socket = None;
        self.applicants.clear();
        if let Order::Drop = order {
            tokio::time::sleep(RECONNECT).await;
        }
        let (socket, _) = connect_async(&self.url).await.unwrap();
        self.socket = Some(socket);
        match order {
            Order::Reload => {
                let saved = self.saved.clone().expect("something was saved");
                let (room, outputs) = Room::restore(&saved).unwrap();
                self.room = room;
                self.carry_out(outputs).await;
            }
            Order::Drop => self.input(Input::Reconnected).await,
        }
    }

    fn show(&self, status: Status) {
        self.shared.status.lock().unwrap()[self.index] = status;
    }

    async fn input(&mut self, input: Input) {
        let now = self.start.elapsed().as_millis() as u64;
        let outputs = self.room.handle(input, now);
        self.carry_out(outputs).await;
    }

    async fn carry_out(&mut self, outputs: Vec<Output>) {
        let mut queue = VecDeque::from(outputs);
        while let Some(output) = queue.pop_front() {
            match output {
                Output::Send(message) => {
                    let bytes = encode(&message);
                    self.shared
                        .to_server
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    if let Some(socket) = &mut self.socket {
                        let _ = socket.send(Message::Binary(bytes.into())).await;
                    }
                }
                Output::Save(saved) => self.saved = Some(saved),
                Output::Event(Event::Knock { applicant, .. }) => {
                    self.applicants.push_back(applicant);
                    queue.extend(self.admit_next());
                }
                Output::Event(Event::Epoch(epoch)) => {
                    self.last = Status {
                        safety_code: Some(epoch.safety_code),
                        members: epoch.members.len(),
                        ended: false,
                    };
                    self.show(self.last.clone());
                    queue.extend(self.admit_next());
                }
                Output::Event(Event::Ended(_)) => {
                    self.shared.status.lock().unwrap()[self.index].ended = true;
                }
                _ => {}
            }
        }
    }

    /// Admits whoever knocked first. While another commit is on its way the
    /// core ignores this, and the next epoch tries again.
    fn admit_next(&mut self) -> Vec<Output> {
        let now = self.start.elapsed().as_millis() as u64;
        let Some(applicant) = self.applicants.front().cloned() else {
            return Vec::new();
        };
        let outputs = self.room.handle(Input::Admit(applicant), now);
        if !outputs.is_empty() {
            self.applicants.pop_front();
        }
        outputs
    }
}

struct Bench {
    server: Server,
    shared: Arc<Shared>,
    orders: Vec<mpsc::UnboundedSender<Order>>,
    link: Option<Link>,
}

impl Bench {
    async fn new() -> Self {
        let mut bench = Self {
            server: Server::start().await,
            shared: Arc::default(),
            orders: Vec::new(),
            link: None,
        };
        let room = Room::create("0", Mode::SFU, "");
        bench.link = Some(Link::parse(&room.0.link().token()).unwrap());
        bench.add(room).await;
        assert!(bench.settled(1).await.is_some());
        bench
    }

    async fn add(&mut self, room: (Room, Vec<Output>)) {
        let index = self.orders.len();
        self.shared.status.lock().unwrap().push(Status::default());
        let (sender, orders) = mpsc::unbounded_channel();
        self.orders.push(sender);
        let client = Client::start(&self.server.url, index, room, self.shared.clone()).await;
        tokio::spawn(client.run(orders));
    }

    async fn join(&mut self) {
        let link = Link::parse(&self.link.as_ref().unwrap().token()).unwrap();
        let name = self.orders.len().to_string();
        self.add(Room::join(link, &name)).await;
    }

    fn order(&self, clients: std::ops::Range<usize>, order: Order) {
        for index in clients {
            self.shared.status.lock().unwrap()[index] = Status::default();
            self.orders[index].send(order).unwrap();
        }
    }

    /// Until `people` clients are in one epoch that has them all.
    async fn settled(&self, people: usize) -> Option<Duration> {
        let start = Instant::now();
        while start.elapsed() < GIVE_UP {
            if self.agreeing(people) == people {
                return Some(start.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        None
    }

    fn agreeing(&self, people: usize) -> usize {
        let status = self.shared.status.lock().unwrap();
        let code = &status[0].safety_code;
        status
            .iter()
            .filter(|one| one.members == people && one.safety_code.is_some())
            .filter(|one| one.safety_code == *code)
            .count()
    }

    /// Until no message arrived for a second, or a while if they never stop.
    async fn quiet(&self) {
        let (start, mut last) = (Instant::now(), u64::MAX);
        while start.elapsed() < QUIET_AT_MOST {
            let now = self.shared.from_server.load(Ordering::Relaxed);
            if now == last {
                return;
            }
            last = now;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn measure(&mut self, name: &str, people: usize, act: Act) {
        self.quiet().await;
        let counters = |shared: &Shared| {
            [&shared.from_server, &shared.to_server, &shared.closed]
                .map(|counter| counter.load(Ordering::Relaxed))
        };
        let before = counters(&self.shared);
        let cpu = self.server.cpu();
        let start = Instant::now();
        match act {
            Act::JoinOne => self.join().await,
            Act::JoinRest => {
                while self.orders.len() < people {
                    self.join().await;
                }
            }
            Act::Order(clients, order) => self.order(clients, order),
        }
        let settled = self.settled(people).await.map(|_| start.elapsed());
        self.quiet().await;
        let after = counters(&self.shared);
        let mb = |index: usize| (after[index] - before[index]) as f64 / 1e6;
        let ended = self
            .shared
            .status
            .lock()
            .unwrap()
            .iter()
            .filter(|one| one.ended)
            .count();
        println!(
            "{name:28} | {:>8} | {:8.1} | {:8.1} | {:7.2} s | {:5} / {:5} | {:6} | {}/{people}{}",
            settled.map_or("never".to_owned(), |time| format!(
                "{:.2} s",
                time.as_secs_f64()
            )),
            mb(0),
            mb(1),
            (self.server.cpu() - cpu).as_secs_f64(),
            self.server.memory_mib(),
            self.server.peak_memory_mib(),
            after[2] - before[2],
            self.agreeing(people),
            if ended > 0 {
                format!(", {ended} ended")
            } else {
                String::new()
            },
        );
    }
}

enum Act {
    JoinOne,
    JoinRest,
    Order(std::ops::Range<usize>, Order),
}

#[tokio::main]
async fn main() {
    let people: usize = std::env::args()
        .skip(1)
        .find_map(|argument| argument.parse().ok())
        .unwrap_or(100);
    println!("{people} people");
    println!(
        "what                         | until in |   MB out |    MB in | server CPU | MiB now / peak | closed | in one epoch"
    );
    let (last, fifth) = (people - 1, people - people / 5);
    let mut bench = Bench::new().await;
    for (what, people, act) in [
        ("all but one join at once", last, Act::JoinRest),
        ("the last joins", people, Act::JoinOne),
        (
            "one reloads",
            people,
            Act::Order(last..people, Order::Reload),
        ),
        (
            "a fifth reload",
            people,
            Act::Order(fifth..people, Order::Reload),
        ),
        (
            "all lose the connection",
            people,
            Act::Order(0..people, Order::Drop),
        ),
    ] {
        bench.measure(what, people, act).await;
    }
}
