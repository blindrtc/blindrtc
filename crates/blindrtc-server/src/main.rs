use blindrtc_server::relay::Config;
use blindrtc_wire::{IceServer, MAX_PASSWORD_BYTES};
use serde_json::Value;
use std::env::VarError;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::ExitCode;
use tokio::net::{TcpListener, UdpSocket, lookup_host};

/// Nothing slows down whoever guesses, so guessing has to be hopeless.
const MIN_PASSWORD_CHARS: usize = 12;

const USAGE: &str = "\
blindrtc-server: the relay of SPEC.md §4.3, the SFU of §3.6 and STUN.

Settings, all optional:
  BLINDRTC_LISTEN         address to listen on (default 127.0.0.1:8080)
  BLINDRTC_MEDIA_ADDRESS  where members reach the SFU and STUN over UDP, as
                          name:port or ip:port (default 127.0.0.1:8081). A name
                          is looked up once, at the start
  BLINDRTC_CREATE_PASSWORD  what opening a room takes, at least 12 characters,
                          best random ones (default: anyone opens rooms).
                          Joining one takes only its link
  BLINDRTC_ICE_SERVERS    JSON list of more RTCIceServer objects (default [])
  BLINDRTC_SFU_MEMBERS    members an SFU room holds, 1 to 100 (default 100)
  BLINDRTC_REPLAY_MIB     memory for messages kept, encrypted and for at most
                          two minutes, for who loses the connection (default
                          256; 0 keeps none)

It speaks plain WebSocket: put a TLS proxy in front of it.";

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if !arguments.is_empty() {
        let help = matches!(arguments[..], [ref one] if one == "--help" || one == "-h");
        eprintln!("{USAGE}");
        return if help {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let (listen, media, mut config) = match settings() {
        Ok(settings) => settings,
        Err(problem) => {
            eprintln!("blindrtc-server: {problem}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind(&listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("blindrtc-server: cannot listen on {listen}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (socket, address) = match open_media(&media).await {
        Ok(opened) => opened,
        Err(problem) => {
            eprintln!("blindrtc-server: BLINDRTC_MEDIA_ADDRESS {media}: {problem}");
            return ExitCode::FAILURE;
        }
    };
    if !address.ip().is_loopback() {
        let host = media
            .rsplit_once(':')
            .map_or(media.as_str(), |(host, _)| host);
        let stun = IceServer {
            urls: vec![format!("stun:{host}:{}", address.port())],
            ..IceServer::default()
        };
        config.ice_servers.insert(0, stun);
        if config.create_password.is_empty() {
            eprintln!(
                "blindrtc-server: anyone who finds this server can open rooms on it, \
                 as BLINDRTC_CREATE_PASSWORD is not set"
            );
        }
    }
    eprintln!(
        "blindrtc-server: listening on ws://{}, media on udp {address}",
        listener
            .local_addr()
            .map_or("?".to_owned(), |a| a.to_string()),
    );
    tokio::select! {
        result = blindrtc_server::serve(listener, socket, address, config) => {
            if let Err(error) = result {
                eprintln!("blindrtc-server: {error}");
                return ExitCode::FAILURE;
            }
        }
        _ = tokio::signal::ctrl_c() => {}
    }
    ExitCode::SUCCESS
}

/// Opens the media socket, and says where members reach it. The socket listens
/// on that very address if this machine has it: listening on all of them, a
/// machine with several answers from another one, which browsers ignore. Behind
/// NAT or in a container the machine does not have it, and has to listen on all.
async fn open_media(media: &str) -> Result<(UdpSocket, SocketAddr), String> {
    let found: Vec<SocketAddr> = lookup_host(media)
        .await
        .map_err(|error| error.to_string())?
        .collect();
    let mut address = *found
        .iter()
        .find(|address| address.is_ipv4())
        .or(found.first())
        .ok_or("no address found")?;
    if address.ip().is_unspecified() {
        return Err("members cannot reach this address".to_owned());
    }
    let every: IpAddr = match address {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = match UdpSocket::bind(address).await {
        Err(error) if error.kind() == ErrorKind::AddrNotAvailable => {
            UdpSocket::bind((every, address.port())).await
        }
        opened => opened,
    }
    .map_err(|error| error.to_string())?;
    address.set_port(socket.local_addr().map_err(|e| e.to_string())?.port());
    Ok((socket, address))
}

fn settings() -> Result<(String, String, Config), String> {
    let var = |name| match std::env::var(name) {
        Ok(value) => Ok(Some(value).filter(|value| !value.is_empty())),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{name} is not UTF-8")),
    };
    let listen = var("BLINDRTC_LISTEN")?.unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let media = var("BLINDRTC_MEDIA_ADDRESS")?.unwrap_or_else(|| "127.0.0.1:8081".to_owned());
    let mut config = Config::default();
    if let Some(password) = var("BLINDRTC_CREATE_PASSWORD")? {
        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(format!(
                "BLINDRTC_CREATE_PASSWORD is shorter than {MIN_PASSWORD_CHARS} characters"
            ));
        }
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(format!(
                "BLINDRTC_CREATE_PASSWORD is longer than {MAX_PASSWORD_BYTES} bytes"
            ));
        }
        config.create_password = password;
    }
    if let Some(text) = var("BLINDRTC_ICE_SERVERS")? {
        config.ice_servers =
            ice_servers(&text).ok_or("BLINDRTC_ICE_SERVERS is not a JSON list of RTCIceServer")?;
    }
    if let Some(text) = var("BLINDRTC_SFU_MEMBERS")? {
        config.sfu_members = text
            .parse()
            .ok()
            .filter(|members| (1..=100).contains(members))
            .ok_or("BLINDRTC_SFU_MEMBERS is not a number from 1 to 100")?;
    }
    if let Some(text) = var("BLINDRTC_REPLAY_MIB")? {
        config.replay_bytes =
            text.parse::<u32>()
                .map_err(|_| "BLINDRTC_REPLAY_MIB is not a number")? as usize
                * (1 << 20);
    }
    Ok((listen, media, config))
}

/// `urls` is one or a list, as browsers take it.
fn ice_servers(json: &str) -> Option<Vec<IceServer>> {
    let servers: Vec<Value> = serde_json::from_str(json).ok()?;
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let optional = |value: &Value| match value {
        Value::Null => Some(String::new()),
        value => text(value),
    };
    let read = |server: &Value| {
        Some(IceServer {
            urls: match &server["urls"] {
                Value::Array(urls) => urls.iter().map(text).collect::<Option<_>>()?,
                url => vec![text(url)?],
            },
            username: optional(&server["username"])?,
            credential: optional(&server["credential"])?,
        })
    };
    servers.iter().map(read).collect()
}
