//! SPEC.md §4.6: who may commit what, concurrent commits, leaving and removal.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::lobby::{self, LobbyMessage};
use blindrtc_core::room::{End, Input};
use blindrtc_core::wire::{RoomExtension, decode, encode};
use common::sim::Sim;
use common::*;
use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::{Extension, MlsGroup, UnknownExtension};

fn names(members: &[(&str, bool)]) -> Vec<(String, bool)> {
    members
        .iter()
        .map(|(name, admin)| (name.to_string(), *admin))
        .collect()
}

#[test]
fn two_admins_admitting_at_once_end_in_one_epoch_with_both_admitted() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let bob_leaf = sim.epoch(bob).leaf;
    sim.input(
        alice,
        Input::SetAdmin {
            leaf: bob_leaf,
            admin: true,
        },
    );
    let carol = sim.knock(alice, "carol");
    let dave = sim.knock(alice, "dave");

    let for_carol = sim.applicant(alice, "carol");
    let for_dave = sim.applicant(bob, "dave");
    sim.inputs(vec![
        (alice, Input::Admit(for_carol)),
        (bob, Input::Admit(for_dave)),
    ]);

    sim.assert_one_epoch(&[alice, bob, carol, dave]);
    assert_eq!(sim.epoch(alice).members.len(), 4);
}

/// Eve runs a client of her own, which checks nothing before it sends.
fn admit_eve(sim: &mut Sim, admin: usize) -> (Person, MlsGroup) {
    let link = sim.clients[admin].room.link().clone();
    let eve = Person::new("eve");
    let knock = lobby::knock(&eve.key_package());
    sim.inject("eve", [vec![0x01], lobby::seal(&link, &knock)].concat());
    sim.admit(admin, "eve");
    let (_, sealed) = sim
        .log
        .iter()
        .rev()
        .find(|(_, data)| data[0] == 0x01)
        .unwrap();
    let Ok(LobbyMessage::Welcome { welcome, .. }) = lobby::open(&link, &sealed[1..]) else {
        panic!("expected Eve's Welcome");
    };
    let group = eve.join(&welcome);
    (eve, group)
}

/// Eve is admitted like anyone, then sends a commit that adds Frank. She is
/// not an admin, so every member ignores it and the room goes on without her
/// branch.
#[test]
fn a_commit_from_a_member_who_is_not_an_admin_is_ignored() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let (eve, mut eve_group) = admit_eve(&mut sim, alice);
    let epoch = sim.epoch(alice).number;

    let frank = Person::new("frank");
    let forged = commit(&eve, &mut eve_group, vec![], vec![frank.key_package()]).unwrap();
    sim.inject("eve", [vec![0x02], forged.commit].concat());

    assert_eq!(sim.epoch(alice).number, epoch);
    assert_eq!(sim.epoch(bob).number, epoch);
    let carol = sim.knock(alice, "carol");
    sim.admit(alice, "carol");
    sim.assert_one_epoch(&[alice, bob, carol]);
}

#[test]
fn not_even_an_admin_can_change_the_mode_or_the_version_of_a_room() {
    for (v, mode) in [(1, Mode::SFU), (2, Mode::P2P)] {
        let (mut sim, [alice, bob]) = Sim::with(Mode::P2P, ["alice", "bob"]);
        let (eve, mut eve_group) = admit_eve(&mut sim, alice);
        let before = sim.log.len();
        let leaf = eve_group.own_leaf_index().u32();
        sim.input(alice, Input::SetAdmin { leaf, admin: true });
        for (_, data) in &sim.log[before..] {
            let _ = receive(&eve, &mut eve_group, &data[1..]);
        }
        let epoch = sim.epoch(alice).number;
        assert_eq!(eve_group.epoch().as_u64(), epoch);

        let mut extensions = eve_group.extensions().clone();
        let mut room: RoomExtension = decode(&extensions.unknown(0xFB01).unwrap().0).unwrap();
        (room.v, room.mode) = (v, mode);
        let extension = UnknownExtension(encode(&room));
        extensions
            .add_or_replace(Extension::Unknown(0xFB01, extension))
            .unwrap();
        let (changed, ..) = eve_group
            .update_group_context_extensions(&eve.provider, extensions, &eve.signer)
            .unwrap();
        let changed = changed.tls_serialize_detached().unwrap();
        sim.inject("eve", [vec![0x02], changed].concat());

        assert_eq!(sim.epoch(alice).number, epoch, "version {v}, {mode:?}");
        assert_eq!(sim.epoch(bob).number, epoch, "version {v}, {mode:?}");
    }
}

#[test]
fn only_an_admin_can_admit() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");

    let for_carol = sim.applicant(alice, "carol");
    sim.input(bob, Input::Admit(for_carol));
    assert!(sim.clients[carol].events.is_empty());
}

#[test]
fn a_p2p_room_holds_at_most_four_members() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::P2P);
    for name in ["bob", "carol", "dave"] {
        sim.knock(alice, name);
        sim.admit(alice, name);
    }
    let erin = sim.knock(alice, "erin");
    sim.admit(alice, "erin");

    assert_eq!(sim.epoch(alice).members.len(), 4);
    assert!(sim.clients[erin].events.is_empty());
}

#[test]
fn a_member_who_leaves_is_removed_by_the_admin() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");
    sim.admit(alice, "carol");

    sim.input(bob, Input::Leave);

    assert_eq!(sim.ended(bob), Some(End::Left));
    let expected = names(&[("alice", true), ("carol", false)]);
    assert_eq!(sim.members(alice), expected);
    assert_eq!(sim.members(carol), expected);
    sim.assert_one_epoch(&[alice, carol]);
}

#[test]
fn the_last_admin_hands_over_before_leaving() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");
    sim.admit(alice, "carol");

    sim.input(alice, Input::Leave);

    assert_eq!(sim.ended(alice), Some(End::Left));
    let expected = names(&[("bob", true), ("carol", false)]);
    assert_eq!(sim.members(bob), expected);
    assert_eq!(sim.members(carol), expected);
    sim.assert_one_epoch(&[bob, carol]);
}

#[test]
fn a_removed_member_ends_its_session() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");
    sim.admit(alice, "carol");

    let carol_leaf = sim.epoch(carol).leaf;
    sim.input(alice, Input::Remove(carol_leaf));

    assert_eq!(sim.ended(carol), Some(End::Removed));
    assert_eq!(sim.members(bob), names(&[("alice", true), ("bob", false)]));
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn removing_an_admin_also_takes_it_off_the_admin_list() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let carol = sim.knock(alice, "carol");
    sim.admit(alice, "carol");
    let bob_leaf = sim.epoch(bob).leaf;
    sim.input(
        alice,
        Input::SetAdmin {
            leaf: bob_leaf,
            admin: true,
        },
    );
    assert_eq!(sim.members(carol)[1], ("bob".to_owned(), true));

    sim.input(alice, Input::Remove(bob_leaf));

    assert_eq!(sim.ended(bob), Some(End::Removed));
    assert_eq!(
        sim.members(carol),
        names(&[("alice", true), ("carol", false)])
    );
}

#[test]
fn whoever_becomes_an_admin_is_shown_who_is_waiting() {
    let (mut sim, [alice, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let carol = sim.knock(alice, "carol");
    let dave = sim.knock(alice, "dave");
    sim.disconnect(dave);
    let leaf = sim.epoch(bob).leaf;

    sim.input(alice, Input::SetAdmin { leaf, admin: true });
    let shown: Vec<_> = sim.knocks(bob).into_iter().map(|(_, name)| name).collect();
    assert_eq!(shown, ["carol"], "dave gave up");
    assert_eq!(sim.knocks(alice).len(), 3, "alice was shown them already");

    sim.admit(bob, "carol");
    assert_eq!(sim.names(carol), ["alice", "bob", "carol"]);
    sim.assert_one_epoch(&[alice, bob, carol]);
}
