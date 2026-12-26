//! Every message of SPEC.md §3.4, §3.6, §4.2, §4.3 and §4.4 as its bytes.

use blindrtc_wire::{
    ClientMessage, ErrorCode, Grant, GroupMessage, IceCandidate, IceServer, LobbyMessage, Mode,
    RoomExtension, ServerMessage, Slot, Slots, Track, Wire, decode, encode,
};
use std::fmt::Debug;

const PEER: [u8; 8] = [0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x18];
const OTHER: [u8; 8] = [0x22; 8];
const ROOM: [u8; 16] = [0x33; 16];
const TOKEN: [u8; 16] = [0x44; 16];

fn bytes_of(hex: &str) -> Vec<u8> {
    let digits: Vec<u8> = hex
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .map(|digit| (digit as char).to_digit(16).unwrap() as u8)
        .collect();
    digits.chunks(2).map(|two| two[0] << 4 | two[1]).collect()
}

/// `hex` reads as `value` and back, also with more bytes after it, and no part
/// of it reads as a message.
fn both_ways<T: Wire + PartialEq + Debug>(hex: &str, value: T) {
    let bytes = bytes_of(hex);
    assert_eq!(encode(&value), bytes, "{value:?}");
    let longer = [bytes.as_slice(), &[0xff, 0x00]].concat();
    assert_eq!(decode::<T>(&longer).as_ref(), Some(&value));
    for end in 0..bytes.len() {
        assert_eq!(decode::<T>(&bytes[..end]), None, "{end} bytes of {value:?}");
    }
    assert_eq!(decode(&bytes), Some(value));
}

fn refused<T: Wire + PartialEq + Debug>(hex: &str) {
    assert_eq!(decode::<T>(&bytes_of(hex)), None, "{hex}");
}

#[test]
fn client_messages() {
    let room = "33333333333333333333333333333333";
    let token = "44444444444444444444444444444444";
    both_ways("01 01", ClientMessage::Hello { v: 1 });
    both_ways(
        &format!("02 {room} 02 00"),
        ClientMessage::Create {
            room: ROOM,
            mode: Mode::SFU,
            password: String::new(),
        },
    );
    both_ways(
        &format!("02 {room} 01 02 7077"),
        ClientMessage::Create {
            room: ROOM,
            mode: Mode::P2P,
            password: "pw".into(),
        },
    );
    both_ways(
        &format!("03 {room} 01 00 00"),
        ClientMessage::Join {
            room: ROOM,
            mode: Mode::P2P,
            replaces: None,
            after: None,
        },
    );
    both_ways(
        &format!("03 {room} 01 01{token} 01 0000000000000102"),
        ClientMessage::Join {
            room: ROOM,
            mode: Mode::P2P,
            replaces: Some(TOKEN),
            after: Some(258),
        },
    );
    both_ways(
        "04 00 03 020210",
        ClientMessage::Send {
            to: None,
            data: vec![0x02, 0x02, 0x10],
        },
    );
    both_ways(
        "04 01a1b2c3d4e5f60718 01 01",
        ClientMessage::Send {
            to: Some(PEER),
            data: vec![0x01],
        },
    );
    both_ways(
        "05 03 763d30",
        ClientMessage::SfuOffer {
            sdp: "v=0".to_owned(),
        },
    );
}

#[test]
fn alive() {
    both_ways("89", ServerMessage::Alive);
}

#[test]
fn server_messages() {
    both_ways(
        "81 0a 04 03 733a61 01 75 02 7077",
        ServerMessage::Ready {
            ice_servers: vec![IceServer {
                urls: vec!["s:a".to_owned()],
                username: "u".to_owned(),
                credential: "pw".to_owned(),
            }],
        },
    );
    both_ways(
        "82 a1b2c3d4e5f60718 44444444444444444444444444444444 08 2222222222222222 00",
        ServerMessage::Entered {
            peer: PEER,
            token: TOKEN,
            peers: vec![OTHER],
            missed: None,
        },
    );
    both_ways(
        "82 a1b2c3d4e5f60718 44444444444444444444444444444444 00 01 0000000000000003",
        ServerMessage::Entered {
            peer: PEER,
            token: TOKEN,
            peers: vec![],
            missed: Some(3),
        },
    );
    both_ways("83 a1b2c3d4e5f60718", ServerMessage::Arrived { peer: PEER });
    both_ways(
        "84 a1b2c3d4e5f60718",
        ServerMessage::Departed { peer: PEER },
    );
    both_ways(
        "85 0000000000000007 a1b2c3d4e5f60718 01 01",
        ServerMessage::Message {
            seq: 7,
            from: PEER,
            data: vec![0x01],
        },
    );
    both_ways(
        "86 03 763d30 0b 01 34 a1b2c3d4e5f60718 03",
        ServerMessage::SfuAnswer {
            sdp: "v=0".to_owned(),
            tracks: vec![Track {
                mid: "4".to_owned(),
                peer: PEER,
                slot: Slot::ScreenAudio,
            }],
        },
    );
    both_ways(
        "87 0002 0001",
        ServerMessage::SfuRenegotiate { video: 2, audio: 1 },
    );
    for (hex, code) in [
        ("88 01", ErrorCode::Unsupported),
        ("88 02", ErrorCode::Exists),
        ("88 03", ErrorCode::NoRoom),
        ("88 04", ErrorCode::Mismatch),
        ("88 05", ErrorCode::Full),
        ("88 06", ErrorCode::Order),
        ("88 07", ErrorCode::Denied),
    ] {
        both_ways(hex, ServerMessage::Error { code });
    }
}

#[test]
fn lobby_messages() {
    let to = vec![0xaa, 0xbb];
    both_ways(
        "01 04 00010005",
        LobbyMessage::Knock {
            key_package: vec![0, 1, 0, 5],
        },
    );
    both_ways(
        "02 02 aabb 01 09",
        LobbyMessage::Welcome {
            to: to.clone(),
            welcome: vec![9],
        },
    );
    both_ways(
        "03 02 aabb 01 09",
        LobbyMessage::GroupInfo {
            to,
            group_info: vec![9],
        },
    );
    both_ways("04 01 09", LobbyMessage::Rejoin { commit: vec![9] });
}

#[test]
fn group_messages() {
    both_ways(
        "01 a1b2c3d4e5f60718 05 08 00000002 00000007",
        GroupMessage::Here {
            peer: PEER,
            slots: Slots {
                camera: true,
                mic: true,
                ..Slots::default()
            },
            missing: vec![2, 7],
        },
    );
    both_ways(
        "02 00000002 03 763d30",
        GroupMessage::Offer {
            to: 2,
            sdp: "v=0".to_owned(),
        },
    );
    both_ways(
        "03 00000002 03 763d30",
        GroupMessage::Answer {
            to: 2,
            sdp: "v=0".to_owned(),
        },
    );
    both_ways(
        "04 00000000 10 01 63 01 01 30 01 0001 01 02 7566 00 00 00 00",
        GroupMessage::Ice {
            to: 0,
            candidates: vec![
                IceCandidate {
                    candidate: "c".to_owned(),
                    mid: Some("0".to_owned()),
                    line: Some(1),
                    ufrag: Some("uf".to_owned()),
                },
                IceCandidate {
                    candidate: String::new(),
                    mid: None,
                    line: None,
                    ufrag: None,
                },
            ],
        },
    );
    both_ways("05", GroupMessage::Leaving);
    both_ways(
        "06 1122334455667788 07 6d657268616261",
        GroupMessage::Chat {
            id: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
            text: "merhaba".to_owned(),
        },
    );
    both_ways(
        "07 05 656d6f6a69 02 0102",
        GroupMessage::App {
            kind: "emoji".to_owned(),
            data: vec![1, 2],
        },
    );
}

#[test]
fn the_room_extension() {
    let admin = "55".repeat(32);
    both_ways(
        &format!("01 02 20 {admin} 25 02 aabb {admin} 01 09"),
        RoomExtension {
            v: 1,
            mode: Mode::SFU,
            admins: vec![[0x55; 32]],
            grants: vec![Grant {
                granter_key: vec![0xaa, 0xbb],
                admin: [0x55; 32],
                signature: vec![9],
            }],
        },
    );
}

#[test]
fn a_length_takes_one_two_or_four_bytes() {
    for (length, prefix) in [
        (63, "3f"),
        (64, "4040"),
        (16_383, "7fff"),
        (16_384, "80004000"),
    ] {
        let data = vec![7; length];
        let bytes = [&bytes_of("0400"), &bytes_of(prefix), data.as_slice()].concat();
        let message = ClientMessage::Send { to: None, data };
        assert_eq!(encode(&message), bytes, "{length}");
        assert_eq!(decode(&bytes), Some(message), "{length}");
    }
}

#[test]
fn a_message_that_breaks_the_format_is_refused() {
    refused::<ClientMessage>("");
    refused::<ClientMessage>("00");
    refused::<ClientMessage>("81 00");
    refused::<ServerMessage>("01 01");
    refused::<ServerMessage>("88 08");
    refused::<GroupMessage>("08");
    refused::<LobbyMessage>("05 00");
    // Modes and slots that do not exist.
    refused::<ClientMessage>("02 33333333333333333333333333333333 03");
    refused::<ServerMessage>("86 00 0b 01 34 a1b2c3d4e5f60718 04");
    refused::<GroupMessage>("01 a1b2c3d4e5f60718 10 00");
    // An optional value is there or not.
    refused::<ClientMessage>("04 02 00");
    // Not UTF-8.
    refused::<ClientMessage>("05 02 c328");
    // A list that ends inside one of its values.
    refused::<GroupMessage>("01 a1b2c3d4e5f60718 00 05 00000002 00");
}

#[test]
fn a_length_that_lies_is_refused() {
    refused::<ClientMessage>("04 00 03 0202");
    // A gibibyte, almost: refused before any memory is taken for it.
    refused::<ClientMessage>("04 00 bfffffff 02");
    // Longer than it needs to be, so that each message has one spelling.
    refused::<ClientMessage>("04 00 4003 020210");
    refused::<ClientMessage>("04 00 80000003 020210");
    refused::<ClientMessage>("04 00 c000000000000003 020210");
}

/// Whatever arrives, reading it ends, and what it reads as has one spelling.
#[test]
fn random_bytes_never_panic() {
    fn try_all(bytes: &[u8]) {
        fn one<T: Wire + PartialEq + Debug>(bytes: &[u8]) {
            if let Some(message) = decode::<T>(bytes) {
                assert!(bytes.starts_with(&encode(&message)), "{message:?}");
            }
        }
        one::<ClientMessage>(bytes);
        one::<ServerMessage>(bytes);
        one::<LobbyMessage>(bytes);
        one::<GroupMessage>(bytes);
        one::<RoomExtension>(bytes);
    }
    let mut state = 1u64;
    let mut random = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 40) as u8
    };
    for _ in 0..200_000 {
        let length = random() % 48;
        // Small values make more lengths that fit.
        let mut bytes: Vec<u8> = (0..length)
            .map(|_| random() & if random() & 1 == 0 { 0x0f } else { 0xff })
            .collect();
        if let Some(first) = bytes.first_mut() {
            *first &= 0x8f;
        }
        try_all(&bytes);
    }
}
