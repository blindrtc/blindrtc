//! SPEC.md §3.4 to §3.6: the media layer's decisions, without a room.

use blindrtc_core::media::session::{Command, Media, RemoteTrack, Signal};
use blindrtc_wire::{GroupMessage, Mode, PeerId, Slot, Slots, Track};

const KEY: [u8; 32] = [1; 32];

fn opens(out: &[Command]) -> Vec<(u32, bool)> {
    out.iter()
        .filter_map(|command| match command {
            Command::Open { leaf, offer } => Some((*leaf, *offer)),
            _ => None,
        })
        .collect()
}

fn closes(out: &[Command]) -> Vec<u32> {
    out.iter()
        .filter_map(|command| match command {
            Command::Close { leaf } => Some(*leaf),
            _ => None,
        })
        .collect()
}

fn sent(out: &[Command]) -> Vec<&GroupMessage> {
    out.iter()
        .filter_map(|command| match command {
            Command::Send(message) => Some(message),
            _ => None,
        })
        .collect()
}

/// A name as a peer id.
fn name_bytes(name: &str) -> PeerId {
    let mut bytes = name.bytes();
    std::array::from_fn(|_| bytes.next().unwrap_or(0))
}

fn here(peer: &str) -> GroupMessage {
    GroupMessage::Here {
        peer: name_bytes(peer),
        slots: Slots::default(),
        missing: Vec::new(),
    }
}

fn track(mid: &str, peer: &str, slot: Slot) -> Track {
    Track {
        mid: mid.to_owned(),
        peer: name_bytes(peer),
        slot,
    }
}

#[test]
fn every_epoch_gives_the_transforms_its_keys() {
    let mut media = Media::new(Mode::P2P);
    let out = media.epoch(7, KEY, 1, &[0, 1], &[]);
    assert_eq!(
        out[0],
        Command::Keys {
            epoch: 7,
            base_key: KEY,
            leaf: 1
        }
    );
}

#[test]
fn in_p2p_the_lower_leaf_offers_to_each_member() {
    let mut media = Media::new(Mode::P2P);
    let out = media.epoch(1, KEY, 1, &[0, 1, 2], &[]);
    assert_eq!(opens(&out), [(0, false), (2, true)]);
    let out = media.epoch(2, KEY, 1, &[0, 1, 2, 3], &[]);
    assert_eq!(opens(&out), [(3, true)], "only the new member");
}

#[test]
fn a_member_who_leaves_is_closed_and_one_who_rejoins_is_opened_again() {
    let mut media = Media::new(Mode::P2P);
    media.epoch(1, KEY, 0, &[0, 1, 2], &[]);
    let out = media.epoch(2, KEY, 0, &[0, 2], &[1]);
    assert_eq!(closes(&out), [1]);
    assert!(out.contains(&Command::Left { leaf: 1 }));

    let out = media.epoch(3, KEY, 0, &[0, 2], &[2]);
    assert_eq!(closes(&out), [2], "a rejoin at the same leaf");
    assert_eq!(opens(&out), [(2, true)]);
}

#[test]
fn a_newcomer_is_greeted_once_and_so_is_who_asks() {
    let mut media = Media::new(Mode::P2P);
    media.epoch(1, KEY, 0, &[0, 1], &[]);
    let greets = |media: &mut Media, from, message| {
        let out = media.message(from, message);
        out.iter().any(|c| matches!(c, Command::Greet { .. }))
    };
    assert!(!greets(&mut media, 1, here("bob")), "he was there before");
    media.epoch(2, KEY, 0, &[0, 1, 2], &[]);
    assert!(greets(&mut media, 2, here("carol")));
    assert!(!greets(&mut media, 2, here("carol")));
    media.epoch(3, KEY, 0, &[0, 1, 2], &[2]);
    assert!(greets(&mut media, 2, here("carol")), "she rejoined");
    let ask = |leaf| GroupMessage::Here {
        peer: name_bytes("bob"),
        slots: Slots::default(),
        missing: vec![leaf],
    };
    assert!(greets(&mut media, 1, ask(0)));
    assert!(!greets(&mut media, 1, ask(2)));
}

#[test]
fn signals_go_only_between_the_two_ends_of_a_connection() {
    let mut media = Media::new(Mode::P2P);
    media.epoch(1, KEY, 1, &[0, 1, 2], &[]);
    let out = media.signal(2, Signal::Offer("v=0".to_owned()));
    assert_eq!(
        sent(&out),
        [&GroupMessage::Offer {
            to: 2,
            sdp: "v=0".to_owned()
        }]
    );
    assert!(media.signal(9, Signal::Offer("v=0".to_owned())).is_empty());

    let answer = GroupMessage::Answer {
        to: 1,
        sdp: "a".to_owned(),
    };
    assert_eq!(
        media.message(2, answer),
        [Command::Signal {
            from: 2,
            signal: Signal::Answer("a".to_owned())
        }]
    );
    let for_someone_else = GroupMessage::Offer {
        to: 0,
        sdp: "o".to_owned(),
    };
    assert!(media.message(2, for_someone_else).is_empty());
    let from_a_stranger = GroupMessage::Offer {
        to: 1,
        sdp: "o".to_owned(),
    };
    assert!(media.message(7, from_a_stranger).is_empty());
}

#[test]
fn an_sfu_room_opens_no_peer_connections_and_ignores_p2p_offers() {
    let mut media = Media::new(Mode::SFU);
    let out = media.epoch(1, KEY, 0, &[0, 1], &[]);
    assert!(opens(&out).is_empty());
    let offer = GroupMessage::Offer {
        to: 0,
        sdp: "o".to_owned(),
    };
    assert!(media.message(1, offer).is_empty());
}

#[test]
fn sfu_tracks_map_to_leaves_through_here() {
    let mut media = Media::new(Mode::SFU);
    media.epoch(1, KEY, 0, &[0, 1, 2], &[]);
    let tracks = vec![
        track("4", "bob", Slot::Camera),
        track("5", "carol", Slot::Mic),
    ];
    assert!(
        media.sfu_tracks(tracks).is_empty(),
        "no member named them yet"
    );

    let out = media.message(1, here("bob"));
    let bob_camera = RemoteTrack {
        mid: "4".to_owned(),
        leaf: 1,
        slot: Slot::Camera,
    };
    assert!(out.contains(&Command::Tracks(vec![bob_camera.clone()])));

    let out = media.message(2, here("carol"));
    let carol_mic = RemoteTrack {
        mid: "5".to_owned(),
        leaf: 2,
        slot: Slot::Mic,
    };
    let both = vec![bob_camera.clone(), carol_mic];
    assert!(out.contains(&Command::Tracks(both)));

    let out = media.epoch(2, KEY, 0, &[0, 1], &[]);
    assert!(
        out.contains(&Command::Tracks(vec![bob_camera])),
        "carol left"
    );
}

#[test]
fn a_peer_named_by_no_member_keeps_its_track_hidden() {
    let mut media = Media::new(Mode::SFU);
    media.epoch(1, KEY, 0, &[0, 1], &[]);
    media.message(1, here("bob"));
    let out = media.sfu_tracks(vec![track("4", "mallory", Slot::Camera)]);
    assert!(out.is_empty());
    assert!(media.message(5, here("mallory")).is_empty(), "not a member");
}
