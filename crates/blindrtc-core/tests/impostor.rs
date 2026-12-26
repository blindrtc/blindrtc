//! SPEC.md §4.5 to §4.7: whoever has the link can answer knocks, and knows the
//! KeyPackages of those who knocked. Only an admin whom the link vouches for
//! lets anyone in.

mod common;

use blindrtc_core::fingerprint;
use blindrtc_core::link::{Link, Mode};
use blindrtc_core::lobby::{self, LobbyMessage};
use blindrtc_core::room::Input;
use blindrtc_core::wire::{Grant, RoomExtension, decode, encode};
use common::sim::Sim;
use common::*;
use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::*;
use openmls_traits::signatures::Signer as _;

fn link_of(sim: &Sim, person: usize) -> Link {
    sim.clients[person].room.link().clone()
}

fn make_admin(sim: &mut Sim, by: usize, person: usize) {
    let leaf = sim.epoch(person).leaf;
    sim.input(by, Input::SetAdmin { leaf, admin: true });
}

fn sealed(link: &Link, message: &LobbyMessage) -> Vec<u8> {
    [vec![0x01], lobby::seal(link, message)].concat()
}

/// The last KeyPackage each of these people knocked with, which everyone with
/// the link can read.
fn knocked(sim: &Sim, link: &Link, names: &[&str]) -> Vec<KeyPackage> {
    let reader = Person::new("reader");
    let mut packages: Vec<_> = sim
        .log
        .iter()
        .filter(|(_, data)| data[0] == 0x01)
        .filter_map(|(_, data)| match lobby::open(link, &data[1..]) {
            Ok(LobbyMessage::Knock { key_package }) => {
                lobby::read_key_package(&key_package, reader.provider.crypto()).ok()
            }
            _ => None,
        })
        .collect();
    packages.reverse();
    names
        .iter()
        .map(|name| {
            let of_name = |package: &&KeyPackage| {
                let credential = package.leaf_node().credential().clone();
                BasicCredential::try_from(credential).unwrap().identity() == name.as_bytes()
            };
            packages.iter().find(of_name).expect("a knock").clone()
        })
        .collect()
}

/// A group of Mallory's own with these people in it, that says the first of
/// them is its admin, and `herself` that Mallory is one too.
fn trap(mallory: &Person, people: &[KeyPackage], herself: bool) -> (MlsGroup, MlsMessageOut) {
    let first = people[0].leaf_node().signature_key().as_slice();
    let mut admins = vec![fingerprint(first)];
    if herself {
        admins.push(fingerprint(mallory.signer.public()));
    }
    let room = RoomExtension {
        v: 1,
        mode: Mode::SFU,
        admins,
        grants: Vec::new(),
    };
    let mut group = mallory.create_room(&room);
    let (provider, signer) = (&mallory.provider, &mallory.signer);
    let (_, welcome, _) = group.add_members(provider, signer, people).unwrap();
    group.merge_pending_commit(provider).unwrap();
    (group, welcome)
}

#[test]
fn nobody_is_let_into_a_room_that_only_names_the_admin_of_the_link() {
    let (mut sim, [alice, _]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let link = link_of(&sim, alice);
    sim.reload(alice);
    let carol = sim.knock(alice, "carol");

    let mallory = Person::new("bob");
    let people = knocked(&sim, &link, &["alice", "carol"]);
    for herself in [false, true] {
        let (_, welcome) = trap(&mallory, &people, herself);
        let answer = lobby::welcome(&people[1], &welcome, mallory.provider.crypto());
        sim.inject("mallory", sealed(&link, &answer));
        assert!(!sim.is_in(carol), "Mallory lists herself: {herself}");
    }

    sim.admit(alice, "carol");
    assert_eq!(sim.names(carol), ["alice", "bob", "carol"]);
}

#[test]
fn a_member_who_comes_back_takes_help_only_from_people_it_knew() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let link = link_of(&sim, alice);
    sim.reload(alice);
    sim.disconnect(alice);
    sim.disconnect(bob);
    sim.reload(carol);

    let mallory = Person::new("bob");
    let crypto = mallory.provider.crypto();
    let people = knocked(&sim, &link, &["alice", "carol"]);
    for herself in [false, true] {
        let (group, _) = trap(&mallory, &people, herself);
        let info = group
            .export_group_info(crypto, &mallory.signer, true)
            .unwrap();
        let answer = lobby::seal_group_info(&people[1], &info, crypto);
        sim.inject("mallory", sealed(&link, &answer));
        assert!(!sim.is_in(carol), "Mallory lists herself: {herself}");
    }

    sim.reconnect(bob);
    sim.advance(30_000);
    assert!(sim.is_in(carol));
    sim.assert_one_epoch(&[bob, carol]);
}

/// Eve is a member, but no admin.
#[test]
fn a_welcome_from_a_member_who_is_no_admin_is_ignored() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let link = link_of(&sim, alice);
    let eve = Person::new("eve");
    let package = eve.key_package();
    sim.inject("eve", sealed(&link, &lobby::knock(&package)));
    sim.admit(alice, "eve");
    let (_, last) = sim.log.iter().rev().find(|(_, data)| data[0] == 1).unwrap();
    let Ok(LobbyMessage::Welcome { welcome, .. }) = lobby::open(&link, &last[1..]) else {
        panic!("expected Eve's Welcome");
    };
    let mut group = eve.join(&welcome);

    let frank = sim.knock(alice, "frank");
    let packages = knocked(&sim, &link, &["frank"]);
    let added = commit(&eve, &mut group, vec![], packages.clone()).unwrap();
    let welcome = added.welcome_message.unwrap();
    let answer = lobby::welcome(&packages[0], &welcome, eve.provider.crypto());
    sim.inject("eve", sealed(&link, &answer));
    assert!(!sim.is_in(frank));

    sim.admit(alice, "frank");
    assert_eq!(sim.names(frank), ["alice", "eve", "frank"]);
}

#[test]
fn a_link_works_as_long_as_the_room_however_its_admins_change() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let link = link_of(&sim, alice);
    make_admin(&mut sim, alice, bob);
    sim.input(alice, Input::Leave);
    make_admin(&mut sim, bob, carol);
    sim.input(bob, Input::Leave);

    assert_eq!(link_of(&sim, carol), link);
    let dave = sim.knock(carol, "dave");
    sim.admit(carol, "dave");
    sim.assert_one_epoch(&[carol, dave]);

    // Carol's leaving makes Dave the admin, and nothing else does.
    sim.input(carol, Input::Leave);
    let erin = sim.knock(dave, "erin");
    sim.admit(dave, "erin");
    sim.assert_one_epoch(&[dave, erin]);
}

#[test]
fn an_admin_left_alone_can_open_the_room_again_for_the_same_link() {
    let (mut sim, [alice, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    let link = link_of(&sim, alice);
    make_admin(&mut sim, alice, bob);
    sim.input(alice, Input::Leave);
    sim.disconnect(bob);
    sim.now += 61_000;
    sim.reload(bob);

    assert_eq!(sim.members(bob), [("bob".to_owned(), true)]);
    assert_eq!(link_of(&sim, bob), link);
    let dave = sim.knock(bob, "dave");
    sim.admit(bob, "dave");
    sim.assert_one_epoch(&[bob, dave]);
}

#[test]
fn whoever_is_no_longer_an_admin_does_not_open_the_room_again() {
    let (mut sim, [alice, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    make_admin(&mut sim, alice, bob);
    let leaf = sim.epoch(alice).leaf;
    sim.input(bob, Input::SetAdmin { leaf, admin: false });
    sim.disconnect(bob);
    sim.disconnect(alice);
    sim.now += 61_000;
    sim.reload(alice);

    assert!(!sim.is_in(alice));
}

/// SPEC.md §4.6, by hand.
fn grant(link: &Link, granter: &Person, admin: &Person) -> Grant {
    let admin = fingerprint(admin.signer.public());
    let content = [b"blindrtc v1 admin".as_slice(), &link.room_id(), &admin].concat();
    Grant {
        granter_key: granter.signer.public().to_vec(),
        admin,
        signature: granter.signer.sign(&content).unwrap(),
    }
}

/// Eve is an admin with a client of her own. Each commit names two more admins,
/// with these grants.
#[test]
fn an_admin_counts_only_with_grants_that_lead_to_the_link() {
    let [frank, grace, mallory] = ["frank", "grace", "mallory"].map(Person::new);
    let elsewhere = Link::new(Mode::SFU, &[0; 32]);
    type Grants<'a> = Box<dyn Fn(&Link, &Person) -> Vec<Grant> + 'a>;
    let cases: Vec<(&str, bool, Grants)> = vec![
        (
            "one after the other",
            true,
            Box::new(|link, eve| vec![grant(link, eve, &frank), grant(link, &frank, &grace)]),
        ),
        (
            "in the wrong order",
            false,
            Box::new(|link, eve| vec![grant(link, &frank, &grace), grant(link, eve, &frank)]),
        ),
        (
            "one missing",
            false,
            Box::new(|link, eve| vec![grant(link, eve, &frank)]),
        ),
        (
            "for another room",
            false,
            Box::new(|link, eve| vec![grant(&elsewhere, eve, &frank), grant(link, eve, &grace)]),
        ),
        (
            "from who is no admin",
            false,
            Box::new(|link, eve| vec![grant(link, &mallory, &frank), grant(link, eve, &grace)]),
        ),
        (
            "for each other",
            false,
            Box::new(|link, _| vec![grant(link, &grace, &frank), grant(link, &frank, &grace)]),
        ),
        (
            "with the signature of another",
            false,
            Box::new(|link, eve| {
                let mut wrong = grant(link, eve, &frank);
                wrong.admin = fingerprint(grace.signer.public());
                vec![grant(link, eve, &frank), wrong]
            }),
        ),
        (
            "more than 32",
            false,
            Box::new(|link, eve| {
                let mut grants = vec![grant(link, eve, &frank); 31];
                grants.push(grant(link, eve, &grace));
                grants
            }),
        ),
    ];
    for (case, holds, grants) in cases {
        let mut sim = Sim::default();
        let alice = sim.open_room("alice", Mode::SFU);
        let link = link_of(&sim, alice);
        let eve = Person::new("eve");
        sim.inject("eve", sealed(&link, &lobby::knock(&eve.key_package())));
        sim.admit(alice, "eve");
        let (_, last) = sim.log.iter().rev().find(|(_, data)| data[0] == 1).unwrap();
        let Ok(LobbyMessage::Welcome { welcome, .. }) = lobby::open(&link, &last[1..]) else {
            panic!("expected Eve's Welcome");
        };
        let mut group = eve.join(&welcome);
        let before = sim.log.len();
        let leaf = group.own_leaf_index().u32();
        sim.input(alice, Input::SetAdmin { leaf, admin: true });
        for (_, data) in &sim.log[before..] {
            let _ = receive(&eve, &mut group, &data[1..]);
        }

        let mut extensions = group.extensions().clone();
        let mut room: RoomExtension = decode(&extensions.unknown(0xFB01).unwrap().0).unwrap();
        for person in [&frank, &grace] {
            room.admins.push(fingerprint(person.signer.public()));
        }
        room.grants.extend(grants(&link, &eve));
        let extension = UnknownExtension(encode(&room));
        extensions
            .add_or_replace(Extension::Unknown(0xFB01, extension))
            .unwrap();
        let (changed, ..) = group
            .update_group_context_extensions(&eve.provider, extensions, &eve.signer)
            .unwrap();
        let epoch = sim.epoch(alice).number;
        let changed = changed.tls_serialize_detached().unwrap();
        sim.inject("eve", [vec![0x02], changed].concat());
        assert_eq!(sim.epoch(alice).number > epoch, holds, "grants {case}");
    }
}
