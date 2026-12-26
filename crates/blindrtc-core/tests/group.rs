//! The ciphersuite works end to end, and members derive the same values.

mod common;

use blindrtc_core::{safety_code, sframe_base_key};
use common::*;
use openmls::prelude::*;

#[test]
fn members_share_one_safety_code_and_one_sframe_base_key() {
    let (alice, bob, carol) = (
        Person::new("alice"),
        Person::new("bob"),
        Person::new("carol"),
    );
    let groups = room(&[&alice, &bob, &carol]);
    let people = [&alice, &bob, &carol];

    let codes: Vec<_> = groups.iter().map(safety_code).collect();
    let keys: Vec<_> = groups
        .iter()
        .zip(people)
        .map(|(group, person)| sframe_base_key(group, person.provider.crypto()).unwrap())
        .collect();
    assert!(codes.iter().all(|code| code == &codes[0]), "{codes:?}");
    assert!(keys.iter().all(|key| key == &keys[0]));
}

#[test]
fn the_safety_code_and_the_sframe_key_change_with_each_epoch() {
    let (alice, bob) = (Person::new("alice"), Person::new("bob"));
    let mut groups = room(&[&alice, &bob]);
    let code = safety_code(&groups[0]);
    let key = sframe_base_key(&groups[0], alice.provider.crypto()).unwrap();

    let refresh = commit(&alice, &mut groups[0], vec![], vec![]).unwrap();
    groups[0].merge_pending_commit(&alice.provider).unwrap();
    receive(&bob, &mut groups[1], &refresh.commit).unwrap();

    assert_ne!(safety_code(&groups[0]), code);
    assert_ne!(
        sframe_base_key(&groups[0], alice.provider.crypto()).unwrap(),
        key
    );
    assert_eq!(safety_code(&groups[0]), safety_code(&groups[1]));
}
