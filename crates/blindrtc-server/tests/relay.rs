use blindrtc_server::relay::{Config, ConnectionId, Output, Relay};
use blindrtc_wire::{
    ClientMessage, ErrorCode, IceServer, Mode, PeerId, ServerMessage, Token, encode,
};

fn relay() -> Relay {
    Relay::new(Config::default())
}

/// A name as an id of `N` bytes.
fn name_bytes<const N: usize>(name: &str) -> [u8; N] {
    let mut bytes = name.bytes();
    std::array::from_fn(|_| bytes.next().unwrap_or(0))
}

fn create_room(room: &str, mode: Mode, password: &str) -> ClientMessage {
    ClientMessage::Create {
        room: name_bytes(room),
        mode,
        password: password.to_owned(),
    }
}

fn join_room(room: &str, mode: Mode, replaces: Option<Token>, after: Option<u64>) -> ClientMessage {
    ClientMessage::Join {
        room: name_bytes(room),
        mode,
        replaces,
        after,
    }
}

fn say(relay: &mut Relay, id: ConnectionId, message: ClientMessage) -> Vec<Output> {
    relay.receive(id, &encode(&message))
}

fn to(out: &[Output], id: ConnectionId) -> Vec<&ServerMessage> {
    out.iter()
        .filter_map(|output| match output {
            Output::Send(to, message) if *to == id => Some(message),
            _ => None,
        })
        .collect()
}

fn error_of(out: &[Output], id: ConnectionId) -> Option<ErrorCode> {
    to(out, id).into_iter().find_map(|message| match message {
        ServerMessage::Error { code } => Some(*code),
        _ => None,
    })
}

struct Entered {
    peer: PeerId,
    token: Token,
    peers: Vec<PeerId>,
    missed: Option<u64>,
}

fn entered(out: &[Output], id: ConnectionId) -> Entered {
    to(out, id)
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::Entered {
                peer,
                token,
                peers,
                missed,
            } => Some(Entered {
                peer: *peer,
                token: *token,
                peers: peers.clone(),
                missed: *missed,
            }),
            _ => None,
        })
        .expect("the connection entered")
}

fn connect(relay: &mut Relay, id: ConnectionId) {
    relay.open(id);
    let out = say(relay, id, ClientMessage::Hello { v: 1 });
    assert!(matches!(to(&out, id)[..], [ServerMessage::Ready { .. }]));
}

fn create(relay: &mut Relay, id: ConnectionId, room: &str, mode: Mode) -> Entered {
    connect(relay, id);
    let out = say(relay, id, create_room(room, mode, ""));
    entered(&out, id)
}

fn join(relay: &mut Relay, id: ConnectionId, room: &str, mode: Mode) -> Vec<Output> {
    connect(relay, id);
    say(relay, id, join_room(room, mode, None, None))
}

fn send(relay: &mut Relay, id: ConnectionId, data: &[u8]) -> Vec<Output> {
    say(
        relay,
        id,
        ClientMessage::Send {
            to: None,
            data: data.to_vec(),
        },
    )
}

#[test]
fn ready_carries_the_configured_ice_servers() {
    let ice_servers = vec![IceServer {
        urls: vec!["stun:stun.example.org".to_owned()],
        ..IceServer::default()
    }];
    let mut relay = Relay::new(Config {
        ice_servers: ice_servers.clone(),
        ..Config::default()
    });
    relay.open(1);
    let out = say(&mut relay, 1, ClientMessage::Hello { v: 1 });
    assert_eq!(to(&out, 1), [&ServerMessage::Ready { ice_servers }]);
}

#[test]
fn another_version_is_unsupported() {
    let mut relay = relay();
    relay.open(1);
    let out = say(&mut relay, 1, ClientMessage::Hello { v: 2 });
    assert_eq!(error_of(&out, 1), Some(ErrorCode::Unsupported));
}

#[test]
fn anything_out_of_order_fails() {
    let mut relay = relay();
    relay.open(1);
    let out = send(&mut relay, 1, &[1]);
    assert_eq!(
        error_of(&out, 1),
        Some(ErrorCode::Order),
        "send before hello"
    );
    let out = say(&mut relay, 1, create_room("r", Mode::P2P, ""));
    assert_eq!(
        error_of(&out, 1),
        Some(ErrorCode::Order),
        "create before hello"
    );

    connect(&mut relay, 1);
    let out = say(&mut relay, 1, ClientMessage::Hello { v: 1 });
    assert_eq!(error_of(&out, 1), Some(ErrorCode::Order), "a second hello");
    let out = send(&mut relay, 1, &[1]);
    assert_eq!(
        error_of(&out, 1),
        Some(ErrorCode::Order),
        "send before entering"
    );

    let out = say(&mut relay, 1, create_room("r", Mode::P2P, ""));
    entered(&out, 1);
    let out = say(&mut relay, 1, join_room("r", Mode::P2P, None, None));
    assert_eq!(error_of(&out, 1), Some(ErrorCode::Order), "a second room");
}

#[test]
fn bytes_that_are_no_client_message_are_ignored() {
    let mut relay = relay();
    relay.open(1);
    assert!(relay.receive(1, b"not a message").is_empty());
    assert!(relay.receive(1, &[]).is_empty());
    connect(&mut relay, 1);
}

#[test]
fn every_message_reaches_everyone_in_one_order_the_sender_included() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    let bob = entered(&join(&mut relay, 2, "r", Mode::P2P), 2);
    let carol = entered(&join(&mut relay, 3, "r", Mode::P2P), 3);

    let mut out = send(&mut relay, 2, &[1]);
    out.extend(send(&mut relay, 3, &[2]));
    out.extend(send(&mut relay, 2, &[3]));

    let expected = [
        (0, bob.peer, &[1][..]),
        (1, carol.peer, &[2][..]),
        (2, bob.peer, &[3][..]),
    ];
    for id in 1..=3 {
        let got: Vec<_> = to(&out, id)
            .into_iter()
            .map(|message| match message {
                ServerMessage::Message { seq, from, data } => (*seq, *from, data.as_slice()),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(got, expected, "connection {id}");
    }
}

#[test]
fn entering_tells_the_others_and_lists_them() {
    let mut relay = relay();
    let alice = create(&mut relay, 1, "r", Mode::P2P);
    assert!(alice.peers.is_empty());
    let out = join(&mut relay, 2, "r", Mode::P2P);
    let bob = entered(&out, 2);
    assert_eq!(bob.peers, std::slice::from_ref(&alice.peer));
    assert_eq!(to(&out, 1), [&ServerMessage::Arrived { peer: bob.peer }]);
    assert_ne!(alice.peer, bob.peer);
}

#[test]
fn opening_a_room_takes_the_servers_password_and_joining_takes_none() {
    let mut relay = Relay::new(Config {
        create_password: "right password".into(),
        ..Config::default()
    });
    connect(&mut relay, 1);
    for wrong in ["", "right", "right password!", "Right password"] {
        let out = say(&mut relay, 1, create_room("r", Mode::P2P, wrong));
        assert_eq!(error_of(&out, 1), Some(ErrorCode::Denied), "{wrong:?}");
        assert_eq!(relay.rooms(), 0);
    }
    let out = say(&mut relay, 1, create_room("r", Mode::P2P, "right password"));
    entered(&out, 1);

    connect(&mut relay, 2);
    let out = say(&mut relay, 2, join_room("r", Mode::P2P, None, None));
    entered(&out, 2);
}

#[test]
fn a_server_without_a_password_takes_any() {
    let mut relay = relay();
    connect(&mut relay, 1);
    let out = say(&mut relay, 1, create_room("r", Mode::P2P, "whatever"));
    entered(&out, 1);
}

#[test]
fn a_room_is_created_once_and_joined_with_its_mode() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);

    connect(&mut relay, 2);
    let out = say(&mut relay, 2, create_room("r", Mode::P2P, ""));
    assert_eq!(error_of(&out, 2), Some(ErrorCode::Exists));

    let out = join(&mut relay, 3, "other", Mode::P2P);
    assert_eq!(error_of(&out, 3), Some(ErrorCode::NoRoom));

    let out = join(&mut relay, 4, "r", Mode::SFU);
    assert_eq!(error_of(&out, 4), Some(ErrorCode::Mismatch));
}

#[test]
fn a_p2p_room_takes_eight_connections() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    for id in 2..=8 {
        entered(&join(&mut relay, id, "r", Mode::P2P), id);
    }
    let out = join(&mut relay, 9, "r", Mode::P2P);
    assert_eq!(error_of(&out, 9), Some(ErrorCode::Full));
}

#[test]
fn an_sfu_room_takes_its_members_and_four_more() {
    let mut relay = Relay::new(Config {
        sfu_members: 6,
        ..Config::default()
    });
    create(&mut relay, 1, "r", Mode::SFU);
    for id in 2..=10 {
        entered(&join(&mut relay, id, "r", Mode::SFU), id);
    }
    let out = join(&mut relay, 11, "r", Mode::SFU);
    assert_eq!(error_of(&out, 11), Some(ErrorCode::Full));
}

#[test]
fn leaving_is_departing_for_the_others() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    let bob = entered(&join(&mut relay, 2, "r", Mode::P2P), 2);
    let out = relay.close(2);
    assert_eq!(to(&out, 1), [&ServerMessage::Departed { peer: bob.peer }]);
    assert!(to(&send(&mut relay, 1, &[1]), 2).is_empty());
}

#[test]
fn a_join_that_replaces_a_token_closes_that_connection_at_once() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    let old = entered(&join(&mut relay, 2, "r", Mode::P2P), 2);

    connect(&mut relay, 3);
    let out = say(
        &mut relay,
        3,
        join_room("r", Mode::P2P, Some(old.token), None),
    );
    assert!(out.contains(&Output::Close(2)));
    assert_eq!(
        to(&out, 1),
        [
            &ServerMessage::Departed { peer: old.peer },
            &ServerMessage::Arrived {
                peer: entered(&out, 3).peer
            },
        ]
    );
    assert!(
        relay.close(2).is_empty(),
        "the closed connection is already gone"
    );
}

#[test]
fn replacing_frees_a_place_in_a_full_room() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    let mut last = None;
    for id in 2..=8 {
        last = Some(entered(&join(&mut relay, id, "r", Mode::P2P), id));
    }
    connect(&mut relay, 9);
    let out = say(
        &mut relay,
        9,
        join_room("r", Mode::P2P, Some(last.unwrap().token), None),
    );
    entered(&out, 9);
}

#[test]
fn a_token_from_another_room_replaces_nothing() {
    let mut relay = relay();
    let elsewhere = create(&mut relay, 1, "other", Mode::P2P);
    create(&mut relay, 2, "r", Mode::P2P);
    connect(&mut relay, 3);
    let out = say(
        &mut relay,
        3,
        join_room("r", Mode::P2P, Some(elsewhere.token), None),
    );
    assert!(!out.contains(&Output::Close(1)));
    entered(&out, 3);
}

#[test]
fn a_room_is_forgotten_with_its_last_connection() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::P2P);
    entered(&join(&mut relay, 2, "r", Mode::P2P), 2);
    relay.close(1);
    assert_eq!(relay.rooms(), 1);
    relay.close(2);
    assert_eq!(relay.rooms(), 0);
    create(&mut relay, 3, "r", Mode::SFU);
}

#[test]
fn sfu_offers_belong_to_sfu_rooms() {
    let mut relay = relay();
    create(&mut relay, 1, "p", Mode::P2P);
    let out = say(
        &mut relay,
        1,
        ClientMessage::SfuOffer {
            sdp: "v=0".to_owned(),
        },
    );
    assert_eq!(error_of(&out, 1), Some(ErrorCode::Order));
}

#[test]
fn an_sfu_offer_goes_to_the_sfu_with_its_room_and_peer() {
    let mut relay = relay();
    let alice = create(&mut relay, 1, "r", Mode::SFU);
    let out = say(
        &mut relay,
        1,
        ClientMessage::SfuOffer {
            sdp: "v=0".to_owned(),
        },
    );
    assert_eq!(
        out,
        [Output::SfuOffer {
            id: 1,
            room: name_bytes("r"),
            peer: alice.peer,
            sdp: "v=0".to_owned(),
        }]
    );
}

#[test]
fn the_sfu_hears_when_a_connection_of_an_sfu_room_leaves() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::SFU);
    let old = entered(&join(&mut relay, 2, "r", Mode::SFU), 2);
    assert!(relay.close(1).contains(&Output::SfuGone(1)));

    connect(&mut relay, 3);
    let out = say(
        &mut relay,
        3,
        join_room("r", Mode::SFU, Some(old.token), None),
    );
    assert!(out.contains(&Output::SfuGone(2)), "replaced");

    create(&mut relay, 4, "p", Mode::P2P);
    assert!(
        !relay
            .close(4)
            .iter()
            .any(|o| matches!(o, Output::SfuGone(_)))
    );
}

#[test]
fn replacing_the_last_connection_finds_the_room_gone() {
    let mut relay = relay();
    let old = create(&mut relay, 1, "r", Mode::P2P);
    connect(&mut relay, 2);
    let out = say(
        &mut relay,
        2,
        join_room("r", Mode::P2P, Some(old.token), None),
    );
    assert!(out.contains(&Output::Close(1)));
    assert_eq!(error_of(&out, 2), Some(ErrorCode::NoRoom));
    assert_eq!(relay.rooms(), 0);
    let out = say(&mut relay, 2, create_room("r", Mode::P2P, ""));
    entered(&out, 2);
}

#[test]
fn a_message_to_a_peer_reaches_only_that_peer_of_the_same_room() {
    let mut relay = relay();
    create(&mut relay, 1, "r", Mode::SFU);
    let bob = entered(&join(&mut relay, 2, "r", Mode::SFU), 2).peer;
    join(&mut relay, 3, "r", Mode::SFU);
    let elsewhere = create(&mut relay, 4, "other", Mode::SFU).peer;

    let send_to = |relay: &mut Relay, peer: PeerId| {
        say(
            relay,
            1,
            ClientMessage::Send {
                to: Some(peer),
                data: vec![1],
            },
        )
    };
    let out = send_to(&mut relay, bob);
    assert_eq!(to(&out, 2).len(), 1);
    assert_eq!(out.len(), 1, "nobody else gets it, the sender included");
    assert!(send_to(&mut relay, elsewhere).is_empty(), "another room");
    assert!(send_to(&mut relay, [0; 8]).is_empty());
}

/// Joins as the connection with `token` that last heard `after`.
fn come_back(relay: &mut Relay, id: ConnectionId, token: Token, after: u64) -> Vec<Output> {
    connect(relay, id);
    let join = join_room("r", Mode::SFU, Some(token), Some(after));
    say(relay, id, join)
}

/// The `seq` and `data` of the messages `id` gets.
fn heard(out: &[Output], id: ConnectionId) -> Vec<(u64, &[u8])> {
    to(out, id)
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::Message { seq, data, .. } => Some((*seq, data.as_slice())),
            _ => None,
        })
        .collect()
}

/// Alice at 1 and Bob at 2, who has heard the message 0.
fn alice_and_bob(relay: &mut Relay) -> Entered {
    create(relay, 1, "r", Mode::SFU);
    let bob = entered(&join(relay, 2, "r", Mode::SFU), 2);
    send(relay, 1, &[1]);
    bob
}

#[test]
fn a_lost_connection_goes_on_as_the_same_peer_with_what_it_missed() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    let out = relay.lose(2);
    let departed = ServerMessage::Departed { peer: bob.peer };
    assert_eq!(to(&out, 1), [&departed]);
    let carol = entered(&join(&mut relay, 3, "r", Mode::SFU), 3).peer;
    send(&mut relay, 1, &[2]);
    let send_to = |relay: &mut Relay, peer: PeerId, data: &[u8]| {
        say(
            relay,
            1,
            ClientMessage::Send {
                to: Some(peer),
                data: data.to_vec(),
            },
        )
    };
    send_to(&mut relay, carol, &[3]);
    send_to(&mut relay, bob.peer, &[4]);

    let out = come_back(&mut relay, 4, bob.token, 0);

    let back = entered(&out, 4);
    assert_eq!((back.peer, back.token), (bob.peer, bob.token));
    assert_eq!(back.missed, Some(2));
    assert_eq!(back.peers.len(), 2);
    assert_eq!(heard(&out, 4), [(1, &[2][..]), (3, &[4][..])]);
    let arrived = ServerMessage::Arrived { peer: bob.peer };
    assert_eq!(to(&out, 1), [&arrived]);
}

#[test]
fn a_connection_the_server_still_holds_open_goes_on_too() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    let out = come_back(&mut relay, 3, bob.token, 0);
    assert!(out.contains(&Output::Close(2)));
    assert!(out.contains(&Output::SfuGone(2)));
    assert_eq!(entered(&out, 3).missed, Some(0));
    assert_eq!(to(&out, 1).len(), 2, "departed, then arrived");
    assert!(relay.close(2).is_empty());
}

#[test]
fn a_room_everyone_lost_stays_until_their_places_expire() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    relay.lose(1);
    relay.lose(2);
    relay.advance(59_000);
    let back = entered(&come_back(&mut relay, 3, bob.token, 0), 3);
    assert_eq!(back.missed, Some(0));
    relay.lose(3);
    relay.advance(118_000);
    assert_eq!(relay.rooms(), 1);
    relay.advance(119_000);
    assert_eq!(relay.rooms(), 0);
}

#[test]
fn a_connection_that_closed_on_purpose_does_not_go_on() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    relay.close(2);
    let back = entered(&come_back(&mut relay, 3, bob.token, 0), 3);
    assert_eq!(back.missed, None);
    assert_ne!(back.peer, bob.peer);
}

#[test]
fn a_reload_frees_the_place_it_replaces() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    relay.lose(2);
    connect(&mut relay, 3);
    let join = join_room("r", Mode::SFU, Some(bob.token), None);
    let back = entered(&say(&mut relay, 3, join), 3);
    assert_eq!(back.missed, None);
    assert_ne!(back.peer, bob.peer);
    let again = entered(&come_back(&mut relay, 4, bob.token, 0), 4);
    assert_eq!(again.missed, None, "the place is gone");
}

#[test]
fn a_place_counts_until_it_expires() {
    let mut relay = Relay::new(Config {
        sfu_members: 1,
        ..Config::default()
    });
    create(&mut relay, 1, "r", Mode::SFU);
    for id in 2..=5 {
        join(&mut relay, id, "r", Mode::SFU);
    }
    relay.lose(5);
    let out = join(&mut relay, 6, "r", Mode::SFU);
    assert_eq!(error_of(&out, 6), Some(ErrorCode::Full));
    relay.advance(60_000);
    entered(&join(&mut relay, 7, "r", Mode::SFU), 7);
}

/// What it missed is gone, so it enters as someone new.
fn enters_anew(relay: &mut Relay, id: ConnectionId, bob: &Entered) {
    let out = come_back(relay, id, bob.token, 0);
    let back = entered(&out, id);
    assert_eq!(back.missed, None);
    assert_ne!(back.peer, bob.peer);
    assert!(heard(&out, id).is_empty());
}

#[test]
fn messages_are_kept_for_two_minutes() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    send(&mut relay, 1, &[2]);
    relay.advance(119_000);
    let back = entered(&come_back(&mut relay, 3, bob.token, 0), 3);
    assert_eq!(back.missed, Some(1));
    relay.advance(120_000);
    enters_anew(&mut relay, 4, &bob);
}

#[test]
fn a_room_keeps_four_mebibytes_at_most() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    relay.lose(2);
    let large = vec![0; 1 << 20];
    for _ in 0..5 {
        send(&mut relay, 1, &large);
    }
    enters_anew(&mut relay, 3, &bob);
}

#[test]
fn a_server_told_to_keep_nothing_resumes_only_who_missed_nothing() {
    let mut relay = Relay::new(Config {
        replay_bytes: 0,
        ..Config::default()
    });
    let bob = alice_and_bob(&mut relay);
    relay.lose(2);
    let back = entered(&come_back(&mut relay, 3, bob.token, 0), 3);
    assert_eq!(back.missed, Some(0));
    relay.lose(3);
    send(&mut relay, 1, &[2]);
    enters_anew(&mut relay, 4, &bob);
}

#[test]
fn a_claim_to_have_heard_what_was_never_sent_is_no_way_back() {
    let mut relay = relay();
    let bob = alice_and_bob(&mut relay);
    let out = come_back(&mut relay, 3, bob.token, u64::MAX);
    assert_eq!(entered(&out, 3).missed, None);
}

/// SPEC.md §4.3: the clear start of a PrivateMessage tells a commit, which
/// grows with the room, from what members say.
#[test]
fn what_members_say_closes_the_connection_over_72_kibibytes() {
    let (application, commit) = (1, 3);
    let message = |content_type: u8, size: usize| {
        let group_id = [&[16], [7; 16].as_slice()].concat();
        let start = [
            &[0x02, 0, 1, 0, 2],
            group_id.as_slice(),
            &[0; 8],
            &[content_type],
        ]
        .concat();
        let mut data = vec![0; size];
        data[..start.len()].copy_from_slice(&start);
        data
    };
    let lobby = |size: usize| [vec![0x01], vec![0; size - 1]].concat();
    let unreadable = |size: usize| vec![0x02; size];
    let limit = 72 << 10;
    for (what, data, passes) in [
        ("said, at the limit", message(application, limit), true),
        ("said, over it", message(application, limit + 1), false),
        ("commit", message(commit, limit + 1), true),
        ("lobby", lobby(limit + 1), true),
        ("no MLS message, at the limit", unreadable(limit), true),
        ("no MLS message, over it", unreadable(limit + 1), false),
    ] {
        let mut relay = relay();
        let bob = alice_and_bob(&mut relay);
        let out = send(&mut relay, 2, &data);
        assert_eq!(out.contains(&Output::TooLarge(2)), !passes, "{what}");
        assert_eq!(heard(&out, 1).len(), usize::from(passes), "{what}");
        if !passes {
            assert_eq!(to(&out, 1), [&ServerMessage::Departed { peer: bob.peer }]);
            enters_anew(&mut relay, 3, &bob);
        }
    }
}
