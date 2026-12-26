//! SPEC.md §4.4: whoever gets a message checks its limits, as a modified
//! client does not. Here Eve has a client of her own.

mod common;

use blindrtc_core::CIPHERSUITE;
use blindrtc_core::link::{Link, Mode};
use blindrtc_core::lobby::{self, LobbyMessage};
use blindrtc_core::media::session::Command;
use blindrtc_core::room::{End, Event, Input, Room};
use blindrtc_core::wire::{GroupMessage, encode};
use common::sim::Sim;
use common::*;
use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::*;

const GROUP_MESSAGE: usize = 64 << 10;

fn sealed(link: &Link, message: &LobbyMessage) -> Vec<u8> {
    [vec![0x01], lobby::seal(link, message)].concat()
}

fn named(name: &[u8]) -> Person {
    let mut person = Person::new("");
    person.credential.credential = BasicCredential::new(name.to_vec()).into();
    person
}

#[test]
fn a_knock_with_a_name_that_breaks_the_rules_is_not_shown() {
    let long = "ş".repeat(32);
    let too_long = format!("{long}x");
    let cases: [(&[u8], bool); 11] = [
        ("Zoë 👩‍💻".as_bytes(), true),
        ("علي".as_bytes(), true),
        (long.as_bytes(), true),
        (too_long.as_bytes(), false),
        (&[b'a'; 100_000], false),
        (b"", false),
        (b"  ", false),
        (b"eve\xff", false),
        (b"eve\nalice", false),
        ("eve\u{202e}ecila".as_bytes(), false),
        ("eve\u{2066}".as_bytes(), false),
    ];
    for (name, shown) in cases {
        let mut sim = Sim::default();
        let alice = sim.open_room("alice", Mode::SFU);
        let link = sim.clients[alice].room.link().clone();
        let knock = lobby::knock(&named(name).key_package());
        sim.inject("eve", sealed(&link, &knock));
        let name = String::from_utf8_lossy(name);
        assert_eq!(sim.knocks(alice).len(), usize::from(shown), "{name:.80?}");
    }
}

/// An admin with a client of its own could skip the knock.
#[test]
fn nobody_is_added_with_a_name_that_breaks_the_rules() {
    for (name, holds) in [("frank", true), ("fr\u{202e}ank", false)] {
        let (mut sim, alice, eve, mut group) = with_eve(Mode::SFU);
        let leaf = group.own_leaf_index().u32();
        let before = sim.log.len();
        sim.input(alice, Input::SetAdmin { leaf, admin: true });
        for (_, data) in &sim.log[before..] {
            let _ = receive(&eve, &mut group, &data[1..]);
        }
        let epoch = sim.epoch(alice).number;
        let frank = named(name.as_bytes()).key_package();
        let committed = commit(&eve, &mut group, vec![], vec![frank]).unwrap();
        sim.inject("eve", [vec![0x02], committed.commit].concat());
        assert_eq!(sim.epoch(alice).number > epoch, holds, "{name:?}");
    }
}

#[test]
fn a_name_is_made_to_fit_the_rules_before_it_is_used() {
    let long = "ş".repeat(40);
    for (given, used) in [
        ("alice", "alice"),
        (" al\nice\u{202e} ", "alice"),
        (long.as_str(), &long[..64]),
        ("", "guest"),
        ("\u{200f}\t", "guest"),
    ] {
        let mut sim = Sim::default();
        let alice = sim.add(Room::create(given, Mode::SFU, ""));
        assert_eq!(sim.names(alice), [used]);
    }
}

/// The server would close the connection over a message of more than 1 MiB, and
/// the client would come back with the same one for ever.
#[test]
fn a_password_no_server_can_have_is_not_sent() {
    for (bytes, ends) in [(1024, None), (1025, Some(End::Denied))] {
        let mut sim = Sim::default();
        let alice = sim.add(Room::create("alice", Mode::SFU, &"x".repeat(bytes)));
        assert_eq!(sim.ended(alice), ends, "{bytes}");
    }
}

#[test]
fn a_knock_over_sixteen_kibibytes_is_not_shown() {
    let of_size = |size: usize| {
        let package = |padding: usize| {
            let person = Person::new("eve");
            let filler = Extension::Unknown(0xFB77, UnknownExtension(vec![0; padding]));
            let capabilities = Capabilities::new(
                None,
                Some(&[CIPHERSUITE]),
                Some(&[
                    ExtensionType::Unknown(0xFB01),
                    ExtensionType::Unknown(0xFB77),
                ]),
                None,
                None,
            );
            let bundle = KeyPackage::builder()
                .leaf_node_capabilities(capabilities)
                .key_package_extensions(Extensions::single(filler).unwrap())
                .build(
                    CIPHERSUITE,
                    &person.provider,
                    &person.signer,
                    person.credential.clone(),
                )
                .unwrap();
            bundle.key_package().clone()
        };
        let length = |package: &KeyPackage| {
            let message = MlsMessageOut::from(package.clone());
            message.tls_serialize_detached().unwrap().len()
        };
        let made = package(1000);
        let made = package(1000 + size - length(&made));
        assert_eq!(length(&made), size);
        made
    };
    for (size, shown) in [(16 << 10, true), ((16 << 10) + 1, false)] {
        let mut sim = Sim::default();
        let alice = sim.open_room("alice", Mode::SFU);
        let link = sim.clients[alice].room.link().clone();
        sim.inject("eve", sealed(&link, &lobby::knock(&of_size(size))));
        assert_eq!(sim.knocks(alice).len(), usize::from(shown), "{size} bytes");
    }
}

/// Alice's room with Eve in it, as a connection of the pretend server.
fn with_eve(mode: Mode) -> (Sim, usize, Person, MlsGroup) {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", mode);
    let link = sim.clients[alice].room.link().clone();
    let eve = Person::new("eve");
    sim.inject("eve", sealed(&link, &lobby::knock(&eve.key_package())));
    sim.admit(alice, "eve");
    let (_, last) = sim.log.iter().rev().find(|(_, data)| data[0] == 1).unwrap();
    let Ok(LobbyMessage::Welcome { welcome, .. }) = lobby::open(&link, &last[1..]) else {
        panic!("expected Eve's Welcome");
    };
    let group = eve.join(&welcome);
    (sim, alice, eve, group)
}

#[test]
fn a_group_message_over_its_limit_is_ignored() {
    let chat = |characters: usize| GroupMessage::Chat {
        id: [0; 8],
        text: "ş".repeat(characters),
    };
    let app = |size: usize| GroupMessage::App {
        kind: "k".to_owned(),
        data: vec![0; size - 7],
    };
    let offer = |size: usize| GroupMessage::Offer {
        to: 0,
        sdp: "s".repeat(size - 9),
    };
    for (what, fits, too_large) in [
        ("chat", chat(4000), chat(4001)),
        ("app", app(GROUP_MESSAGE), app(GROUP_MESSAGE + 1)),
        ("offer", offer(GROUP_MESSAGE), offer(GROUP_MESSAGE + 1)),
    ] {
        if what != "chat" {
            assert_eq!(encode(&fits).len(), GROUP_MESSAGE);
        }
        let (mut sim, alice, eve, mut group) = with_eve(Mode::P2P);
        for (message, taken) in [(fits, 1), (too_large, 0)] {
            let heard = |sim: &Sim| {
                let client = &sim.clients[alice];
                let said = |event: &&Event| matches!(event, Event::Chat { .. } | Event::App { .. });
                let signal = |command: &&Command| matches!(command, Command::Signal { .. });
                client.events.iter().filter(said).count()
                    + client.media.iter().filter(signal).count()
            };
            let before = heard(&sim);
            let message = group
                .create_message(&eve.provider, &eve.signer, &encode(&message))
                .unwrap();
            let message = message.tls_serialize_detached().unwrap();
            sim.inject("eve", [vec![0x02], message].concat());
            assert_eq!(heard(&sim) - before, taken, "{what}");
        }
    }
}

#[test]
fn the_largest_group_message_passes_the_server() {
    let (mut sim, [alice, _]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let app = Input::App {
        kind: "k".to_owned(),
        data: vec![0; GROUP_MESSAGE - 7],
    };
    assert!(!app.is_too_large());
    sim.input(alice, app);
    let (_, data) = sim.log.last().unwrap();
    assert!(data.len() > GROUP_MESSAGE);
    assert!(!blindrtc_core::wire::is_too_large(data), "{}", data.len());
}

#[test]
fn a_connection_has_one_applicant_at_a_time() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let link = sim.clients[alice].room.link().clone();
    for name in ["eve", "eva", "evi"] {
        let knock = lobby::knock(&Person::new(name).key_package());
        sim.inject("eve", sealed(&link, &knock));
    }
    let shown = sim.knocks(alice);
    let gone = gone(&sim, alice);
    assert_eq!(gone, [shown[0].0.clone(), shown[1].0.clone()]);

    let epoch = sim.epoch(alice).number;
    sim.input(alice, Input::Admit(shown[0].0.clone()));
    assert_eq!(sim.epoch(alice).number, epoch);
    sim.input(alice, Input::Admit(shown[2].0.clone()));
    assert_eq!(sim.names(alice), ["alice", "evi"]);
}

#[test]
fn an_applicant_whose_connection_is_gone_no_longer_waits() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    let first = sim.applicant(alice, "bob");
    sim.disconnect(bob);
    assert_eq!(gone(&sim, alice), [first]);

    sim.reconnect(bob);
    sim.admit(alice, "bob");
    assert!(sim.is_in(bob));
}

#[test]
fn an_admin_who_was_away_sees_only_who_still_waits() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    sim.knock(alice, "bob");
    let erin = sim.knock(alice, "erin");
    sim.disconnect(alice);
    sim.disconnect(erin);
    let link = sim.clients[alice].room.link().clone();
    let carol = sim.add(Room::join(link.clone(), "carol"));
    sim.add(Room::join(link, "dave"));
    sim.disconnect(carol);
    sim.reconnect(alice);
    let waiting: Vec<_> = sim
        .knocks(alice)
        .into_iter()
        .filter(|(applicant, _)| !gone(&sim, alice).contains(applicant))
        .map(|(_, name)| name)
        .collect();
    assert_eq!(waiting, ["bob", "dave"]);
}

/// The applicants `index` was told no longer wait.
fn gone(sim: &Sim, index: usize) -> Vec<Vec<u8>> {
    let events = sim.clients[index].events.iter();
    events
        .filter_map(|event| match event {
            Event::KnockGone { applicant } => Some(applicant.clone()),
            _ => None,
        })
        .collect()
}
