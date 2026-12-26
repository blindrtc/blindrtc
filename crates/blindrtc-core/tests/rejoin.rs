//! SPEC.md §4.7: a member that lost its state rejoins with the same signature
//! key, through an external commit of its own that removes its old leaf. What a
//! room accepts, and what it refuses.

mod common;

use blindrtc_core::link::{Link, Mode};
use blindrtc_core::lobby::{self, LobbyMessage};
use blindrtc_core::room::{End, Input};
use blindrtc_core::safety_code;
use common::sim::Sim;
use common::*;
use openmls::prelude::*;

#[test]
fn adding_a_second_leaf_for_a_signature_key_already_in_the_group_is_refused() {
    let (alice, bob) = (Person::new("alice"), Person::new("bob"));
    let mut groups = room(&[&alice, &bob]);

    let bob = bob.reloaded();
    let result = commit(&alice, &mut groups[0], vec![], vec![bob.key_package()]);
    assert!(result.is_err(), "a duplicate signature key was accepted");
}

/// A room of Alice and Bob, and Eve: a person outside the simulation, whom
/// Alice admitted, with the group Eve got.
fn room_with_eve() -> (Sim, usize, usize, Link, Person, MlsGroup) {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let link = sim.clients[alice].room.link().clone();
    let eve = Person::new("eve");
    let knock = lobby::knock(&eve.key_package());
    sim.inject("eve", sealed(&link, &knock));
    sim.admit(alice, "eve");
    let (_, last) = sim.log.iter().rev().find(|(_, data)| data[0] == 1).unwrap();
    let Ok(LobbyMessage::Welcome { welcome, .. }) = lobby::open(&link, &last[1..]) else {
        panic!("expected Eve's Welcome");
    };
    let group = eve.join(&welcome);
    (sim, alice, bob, link, eve, group)
}

fn sealed(link: &Link, message: &LobbyMessage) -> Vec<u8> {
    [vec![0x01], lobby::seal(link, message)].concat()
}

fn rejoin(link: &Link, commit: Vec<u8>) -> Vec<u8> {
    sealed(link, &LobbyMessage::Rejoin { commit })
}

#[test]
fn a_room_takes_the_rejoin_of_a_member() {
    let (mut sim, alice, bob, link, eve, group) = room_with_eve();
    let info = group_info(&eve, &group);
    let eve = eve.reloaded();

    let (eves_group, commit) = external_commit(&eve, &info);
    sim.inject("eve", rejoin(&link, commit));

    for member in [alice, bob] {
        assert_eq!(sim.epoch(member).safety_code, safety_code(&eves_group));
        assert_eq!(sim.epoch(member).members.len(), 3);
    }
}

/// Eve hands a friend all it takes to make an external commit. Only an admin
/// can make someone a member (SPEC.md §4.6).
#[test]
fn nobody_enters_with_a_commit_of_their_own_without_having_been_admitted() {
    let (mut sim, alice, bob, link, eve, group) = room_with_eve();
    let epoch = sim.epoch(alice).number;

    let friend = Person::new("friend");
    let (_, commit) = external_commit(&friend, &group_info(&eve, &group));
    sim.inject("friend", rejoin(&link, commit.clone()));
    sim.inject("friend", [vec![0x02], commit].concat());

    assert_eq!(sim.epoch(alice).number, epoch);
    assert_eq!(sim.epoch(bob).number, epoch);
}

#[test]
fn a_member_cannot_take_another_name_by_rejoining() {
    let (mut sim, alice, bob, link, eve, group) = room_with_eve();
    let epoch = sim.epoch(alice).number;
    let info = group_info(&eve, &group);

    let impostor = Person::with_signer("alice", eve.signer);
    let (_, commit) = external_commit(&impostor, &info);
    sim.inject("eve", rejoin(&link, commit));

    assert_eq!(sim.epoch(alice).number, epoch);
    assert_eq!(sim.epoch(bob).number, epoch);
}

#[test]
fn a_removed_member_cannot_rejoin_with_what_it_knew() {
    let (mut sim, alice, bob, link, eve, group) = room_with_eve();
    let info = group_info(&eve, &group);
    let leaf = leaf_of(&group, &eve).u32();
    sim.input(alice, Input::Remove(leaf));
    let epoch = sim.epoch(alice).number;

    let (_, commit) = external_commit(&eve.reloaded(), &info);
    sim.inject("eve", rejoin(&link, commit));

    assert_eq!(sim.epoch(alice).number, epoch);
    assert_eq!(sim.epoch(bob).number, epoch);
}

/// SPEC.md §2.2: the link opens the lobby, not the member list.
#[test]
fn only_who_knocked_can_read_the_group_info() {
    let (_, _, _, _, eve, group) = room_with_eve();
    let crypto = eve.provider.crypto();
    let (bundle, other) = (eve.key_package_bundle(), eve.key_package_bundle());
    let info = group.export_group_info(crypto, &eve.signer, true).unwrap();

    let message = lobby::seal_group_info(bundle.key_package(), &info, crypto);
    let LobbyMessage::GroupInfo { group_info, .. } = message else {
        panic!("expected a GroupInfo");
    };

    assert!(lobby::open_group_info(&bundle, &group_info, crypto).is_some());
    assert!(lobby::open_group_info(&other, &group_info, crypto).is_none());
}

#[test]
fn a_second_tab_ends_the_first_as_replaced() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let saved = sim.clients[bob].saved.clone().unwrap();
    let saved = saved.replace(&token_of(&saved), "unknown");

    let second = sim.add(blindrtc_core::room::Room::restore(&saved).unwrap());

    assert_eq!(sim.ended(bob), Some(End::Replaced));
    assert_eq!(sim.epoch(second).safety_code, sim.epoch(alice).safety_code);
}

fn token_of(saved: &str) -> String {
    let saved: serde_json::Value = serde_json::from_str(saved).unwrap();
    saved["token"].as_str().unwrap().to_owned()
}
