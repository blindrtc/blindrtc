//! SPEC.md §4.5: opening a room, knocking and admitting.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::room::{End, Event, Input};
use common::sim::Sim;

#[test]
fn alice_admits_bob_and_they_chat() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    let bob = sim.knock(alice, "bob");

    let bob_fingerprint = sim.clients[bob].room.fingerprint();
    assert!(matches!(
        &sim.clients[alice].events[1..],
        [Event::Knock { name, fingerprint, .. }] if name == "bob" && fingerprint == &bob_fingerprint
    ));
    sim.admit(alice, "bob");

    let (a, b) = (sim.epoch(alice), sim.epoch(bob));
    assert_eq!(a.number, 1);
    assert_eq!(a.safety_code, b.safety_code);
    assert_eq!(a.sframe_base_key, b.sframe_base_key);
    assert_eq!(a.members, b.members);
    let names: Vec<_> = a
        .members
        .iter()
        .map(|m| (m.name.as_str(), m.admin))
        .collect();
    assert_eq!(names, [("alice", true), ("bob", false)]);

    let bob_leaf = b.leaf;
    sim.input(bob, Input::Chat("hello alice".into()));
    sim.input(alice, Input::Chat("hello bob".into()));
    let chat = |index: usize| -> Vec<(u32, String)> {
        sim.clients[index]
            .events
            .iter()
            .filter_map(|event| match event {
                &Event::Chat { leaf, ref text, .. } => Some((leaf, text.clone())),
                _ => None,
            })
            .collect()
    };
    assert_eq!(chat(alice), [(bob_leaf, "hello alice".to_owned())]);
    assert_eq!(chat(bob), [(0, "hello bob".to_owned())]);
}

#[test]
fn an_application_sends_its_own_messages_to_the_group() {
    let (mut sim, [alice, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let app = |data| Input::App {
        kind: "emoji".to_owned(),
        data,
    };
    sim.input(alice, app(vec![0, 255]));
    let got = Event::App {
        leaf: 0,
        kind: "emoji".to_owned(),
        data: vec![0, 255],
    };
    assert_eq!(sim.clients[bob].events.last(), Some(&got));
}

#[test]
fn what_is_too_large_to_send_says_so_and_is_not_sent() {
    let (mut sim, [alice, _]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let app = |kind: usize, data: usize| Input::App {
        kind: "k".repeat(kind),
        data: vec![0; data],
    };
    let chat = |characters| Input::Chat("ş".repeat(characters));
    for (fits, too_large) in [
        (chat(4000), chat(4001)),
        (app(1, (64 << 10) - 7), app(1, (64 << 10) - 6)),
        (app((64 << 10) - 6, 0), app((64 << 10) - 5, 0)),
    ] {
        assert!(!fits.is_too_large());
        let before = sim.log.len();
        sim.input(alice, fits);
        assert_eq!(sim.log.len(), before + 1);

        assert!(too_large.is_too_large());
        sim.input(alice, too_large);
        assert_eq!(sim.log.len(), before + 1);
    }
}

#[test]
fn only_admins_are_shown_knocks_and_everyone_agrees_on_the_third_member() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");

    assert!(sim.knocks(bob).is_empty());
    sim.admit(alice, "carol");

    let codes: Vec<_> = [alice, bob, carol]
        .iter()
        .map(|&index| sim.epoch(index).safety_code.clone())
        .collect();
    assert_eq!(sim.epoch(carol).number, 2);
    assert!(codes.iter().all(|code| code == &codes[0]), "{codes:?}");
}

#[test]
fn a_knock_repeats_every_fifteen_seconds_and_is_shown_once() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    let bob = sim.knock(alice, "bob");
    sim.advance(60_000);

    let bob_peer = sim.peer(bob);
    let sent = sim
        .log
        .iter()
        .filter(|(from, data)| *from == bob_peer && data[0] == 0x01)
        .count();
    assert_eq!(sent, 5, "at 0, 15, 30, 45 and 60 s");
    assert_eq!(sim.knocks(alice).len(), 1);
}

#[test]
fn without_an_answer_the_applicant_gives_up_after_five_minutes() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    let bob = sim.knock(alice, "bob");

    sim.advance(299_999);
    assert!(
        !sim.clients[bob]
            .events
            .contains(&Event::Ended(End::NoAnswer))
    );
    sim.advance(1);
    assert_eq!(
        sim.clients[bob].events.last(),
        Some(&Event::Ended(End::NoAnswer))
    );
}
