//! The media layer inside a room: its commands come out of the room, and its
//! messages travel inside MLS.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::media::session::{Command, RemoteTrack, Signal};
use blindrtc_core::room::Input;
use blindrtc_core::wire::{ServerMessage, Slot, Slots, Track};
use common::sim::Sim;

fn room_of_two(mode: Mode) -> (Sim, usize, usize) {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", mode);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    assert!(sim.is_in(bob));
    (sim, alice, bob)
}

fn opens(sim: &Sim, index: usize) -> Vec<(u32, bool)> {
    sim.clients[index]
        .media
        .iter()
        .filter_map(|command| match command {
            Command::Open { leaf, offer } => Some((*leaf, *offer)),
            _ => None,
        })
        .collect()
}

fn last_keys(sim: &Sim, index: usize) -> (u64, [u8; 32]) {
    sim.clients[index]
        .media
        .iter()
        .rev()
        .find_map(|command| match command {
            Command::Keys {
                epoch, base_key, ..
            } => Some((*epoch, *base_key)),
            _ => None,
        })
        .expect("keys were given")
}

#[test]
fn in_p2p_alice_offers_to_bob_through_the_group() {
    let (mut sim, alice, bob) = room_of_two(Mode::P2P);
    assert_eq!(opens(&sim, alice), [(1, true)]);
    assert_eq!(opens(&sim, bob), [(0, false)]);
    assert_eq!(last_keys(&sim, alice), last_keys(&sim, bob));

    sim.input(
        alice,
        Input::Signal {
            to: 1,
            signal: Signal::Offer("v=0 alice".to_owned()),
        },
    );
    assert!(sim.clients[bob].media.contains(&Command::Signal {
        from: 0,
        signal: Signal::Offer("v=0 alice".to_owned()),
    }));
}

#[test]
fn slots_chosen_before_entering_and_changed_later_reach_the_others() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    let bob = sim.knock(alice, "bob");
    let camera = Slots {
        camera: true,
        ..Slots::default()
    };
    sim.input(bob, Input::Slots(camera));
    sim.admit(alice, "bob");
    assert!(sim.clients[alice].media.contains(&Command::Slots {
        leaf: 1,
        slots: camera
    }));

    let nothing = Slots::default();
    sim.input(bob, Input::Slots(nothing));
    let last = sim.clients[alice].media.last();
    let (leaf, slots) = (1, nothing);
    assert_eq!(last, Some(&Command::Slots { leaf, slots }));
}

#[test]
fn leaving_closes_every_connection_on_both_sides() {
    let (mut sim, alice, bob) = room_of_two(Mode::P2P);
    sim.input(bob, Input::Leave);
    assert!(sim.clients[bob].media.contains(&Command::Close { leaf: 0 }));
    assert!(sim.clients[bob].media.contains(&Command::Left { leaf: 0 }));
    assert!(
        sim.clients[alice]
            .media
            .contains(&Command::Close { leaf: 1 })
    );
    assert!(
        sim.clients[alice]
            .media
            .contains(&Command::Left { leaf: 1 })
    );
}

#[test]
fn in_an_sfu_room_the_offer_goes_to_the_server_and_tracks_come_back_as_leaves() {
    let (mut sim, alice, bob) = room_of_two(Mode::SFU);
    assert!(opens(&sim, alice).is_empty());

    sim.input(alice, Input::SfuOffer("v=0 to the sfu".to_owned()));
    assert_eq!(sim.clients[alice].sfu_offers, ["v=0 to the sfu"]);

    let answer = ServerMessage::SfuAnswer {
        sdp: "v=0 from the sfu".to_owned(),
        tracks: vec![Track {
            mid: "4".to_owned(),
            peer: sim.peer(bob),
            slot: Slot::Camera,
        }],
    };
    sim.input(alice, Input::Server(answer));
    let media = &sim.clients[alice].media;
    assert!(media.contains(&Command::SfuAnswer {
        sdp: "v=0 from the sfu".to_owned()
    }));
    assert!(media.contains(&Command::Tracks(vec![RemoteTrack {
        mid: "4".to_owned(),
        leaf: 1,
        slot: Slot::Camera,
    }])));
}

#[test]
fn a_p2p_room_sends_no_sfu_offer() {
    let (mut sim, alice, _) = room_of_two(Mode::P2P);
    sim.input(alice, Input::SfuOffer("v=0".to_owned()));
    assert!(sim.clients[alice].sfu_offers.is_empty());
}

#[test]
fn a_newcomer_follows_a_commit_ordered_before_its_welcome() {
    let (mut sim, alice, bob) = room_of_two(Mode::SFU);
    sim.input(
        alice,
        Input::SetAdmin {
            leaf: 1,
            admin: true,
        },
    );
    let carol = sim.knock(alice, "carol");
    let dave = sim.knock(alice, "dave");
    let carols = sim.applicant(bob, "carol");
    let daves = sim.applicant(alice, "dave");
    // Bob's commit wins. Alice hears it first and commits again at once,
    // before Bob's Welcome to Carol.
    sim.inputs(vec![
        (bob, Input::Admit(carols)),
        (alice, Input::Admit(daves)),
    ]);
    let codes = [alice, bob, carol, dave].map(|who| sim.epoch(who).safety_code.clone());
    assert!(codes.iter().all(|code| *code == codes[0]), "{codes:?}");
}

#[test]
fn a_newcomer_reads_what_was_sent_to_it_before_its_welcome_arrived() {
    let (mut sim, alice, bob) = room_of_two(Mode::P2P);
    let camera = Slots {
        camera: true,
        ..Slots::default()
    };
    sim.input(alice, Input::Slots(camera));
    sim.input(
        alice,
        Input::SetAdmin {
            leaf: 1,
            admin: true,
        },
    );
    // Alice hears the commit before Bob does, so her `slots` is ordered
    // before the Welcome he sends.
    let carol = sim.knock(alice, "carol");
    sim.admit(bob, "carol");
    assert!(sim.is_in(carol));
    assert!(sim.clients[carol].media.contains(&Command::Slots {
        leaf: 0,
        slots: camera
    }));
}
