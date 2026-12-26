mod common;

use blindrtc_core::fingerprint;
use blindrtc_core::link::{Link, Mode};
use blindrtc_core::lobby::{self, LobbyError, LobbyMessage};
use common::*;
use openmls::prelude::*;

fn link() -> Link {
    Link::new(Mode::P2P, &[1; 32])
}

fn knock() -> LobbyMessage {
    LobbyMessage::Knock {
        key_package: vec![0, 1, 0, 5, 9, 9],
    }
}

#[test]
fn a_sealed_message_opens_with_the_same_link() {
    let link = link();
    let sealed = lobby::seal(&link, &knock());
    assert_eq!(lobby::open(&link, &sealed), Ok(knock()));
}

#[test]
fn sealing_twice_gives_different_bytes() {
    let link = link();
    assert_ne!(lobby::seal(&link, &knock()), lobby::seal(&link, &knock()));
}

#[test]
fn another_rooms_link_cannot_open_it() {
    let sealed = lobby::seal(&link(), &knock());
    assert_eq!(lobby::open(&link(), &sealed), Err(LobbyError::Unreadable));
}

#[test]
fn any_changed_byte_makes_it_unreadable() {
    let link = link();
    let sealed = lobby::seal(&link, &knock());
    for index in [0, 11, 12, sealed.len() - 1] {
        let mut changed = sealed.clone();
        changed[index] ^= 1;
        assert_eq!(
            lobby::open(&link, &changed),
            Err(LobbyError::Unreadable),
            "byte {index}"
        );
    }
    assert_eq!(
        lobby::open(&link, &sealed[..11]),
        Err(LobbyError::Unreadable)
    );
}

#[test]
fn an_admin_answers_a_real_knock_with_a_welcome_addressed_to_it() {
    let (alice, bob) = (Person::new("alice"), Person::new("bob"));
    let link = Link::new(Mode::P2P, &fingerprint(alice.signer.public()));
    let crypto = alice.provider.crypto();

    let bob_key_package = bob.key_package();
    let sealed = lobby::seal(&link, &lobby::knock(&bob_key_package));

    let LobbyMessage::Knock { key_package } = lobby::open(&link, &sealed).unwrap() else {
        panic!("expected a knock");
    };
    let key_package = lobby::read_key_package(&key_package, crypto).unwrap();
    let mut group = alice.create_group();
    let committed = commit(&alice, &mut group, vec![], vec![key_package.clone()]).unwrap();
    group.merge_pending_commit(&alice.provider).unwrap();
    let answer = lobby::welcome(
        &key_package,
        committed.welcome_message.as_ref().unwrap(),
        crypto,
    );
    let sealed = lobby::seal(&link, &answer);

    let LobbyMessage::Welcome { to, welcome } = lobby::open(&link, &sealed).unwrap() else {
        panic!("expected a welcome");
    };
    assert_eq!(
        to,
        lobby::applicant_id(&bob_key_package, bob.provider.crypto())
    );
    bob.join(&welcome);
}

#[test]
fn a_knock_that_carries_no_valid_key_package_is_refused() {
    let (alice, bob) = (Person::new("alice"), Person::new("bob"));
    let crypto = alice.provider.crypto();
    assert_eq!(
        lobby::read_key_package(&[0, 1, 0, 5], crypto),
        Err(LobbyError::Malformed)
    );

    let mut group = alice.create_group();
    let committed = commit(&alice, &mut group, vec![], vec![bob.key_package()]).unwrap();
    assert_eq!(
        lobby::read_key_package(&committed.welcome.unwrap(), crypto),
        Err(LobbyError::NotAKeyPackage)
    );
    let key_package = lobby::knock(&alice.key_package());
    let LobbyMessage::Knock { mut key_package } = key_package else {
        unreachable!()
    };
    let last = key_package.len() - 1;
    key_package[last] ^= 1;
    assert_eq!(
        lobby::read_key_package(&key_package, crypto),
        Err(LobbyError::InvalidKeyPackage)
    );
}
