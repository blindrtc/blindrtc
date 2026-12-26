//! Measures the sizes behind the 100-member limit of SPEC.md §4.3. To see the
//! table: `cargo test --test sizes -- --nocapture`.

mod common;

use blindrtc_core::link::{Link, Mode};
use blindrtc_core::lobby;
use blindrtc_core::wire::{Grant, RoomExtension};
use common::*;
use openmls::prelude::*;

const WEBSOCKET_LIMIT: usize = 1 << 20;

#[test]
fn a_welcome_for_the_hundredth_member_fits_in_one_websocket_message() {
    println!("members | key package | commit | welcome | chat message");
    for members in [2usize, 10, 50, 100] {
        let alice = Person::new("alice");
        // As much room extension as SPEC.md §4.6 allows.
        let room = RoomExtension {
            v: 1,
            mode: Mode::SFU,
            admins: vec![[0; 32]; 33],
            grants: vec![
                Grant {
                    granter_key: alice.signer.public().to_vec(),
                    admin: [0; 32],
                    signature: vec![0; 2420],
                };
                32
            ],
        };
        let mut group = alice.create_room(&room);

        // Only Alice's group is measured, so no one else processes this commit.
        let early: Vec<_> = (1..members - 1)
            .map(|i| Person::new(&format!("m{i}")).key_package())
            .collect();
        if !early.is_empty() {
            commit(&alice, &mut group, vec![], early).unwrap();
            group.merge_pending_commit(&alice.provider).unwrap();
        }

        let last = Person::new("last");
        let key_package = last.key_package();
        let key_package_size = {
            use openmls::prelude::tls_codec::Serialize;
            key_package.tls_serialize_detached().unwrap().len()
        };
        let committed = commit(&alice, &mut group, vec![], vec![key_package]).unwrap();
        group.merge_pending_commit(&alice.provider).unwrap();
        let welcome = committed.welcome.unwrap().len();
        let chat = send(&alice, &mut group, &[b'x'; 100]).len();

        println!(
            "{members:7} | {key_package_size:11} | {:6} | {welcome:7} | {chat:12}",
            committed.commit.len(),
        );
        let info = group
            .export_group_info(alice.provider.crypto(), &alice.signer, true)
            .unwrap();
        let answer = lobby::seal_group_info(&last.key_package(), &info, alice.provider.crypto());
        let link = Link::new(Mode::SFU, &[0; 32]);
        let on_the_wire = lobby::seal(&link, &answer).len();
        println!("{members:7} | group_info on the wire: {on_the_wire}");
        let refresh = commit(&alice, &mut group, vec![], vec![]).unwrap().commit;
        println!(
            "{members:7} | commit that refreshes keys: {}",
            refresh.len()
        );
        assert!(refresh.len() < WEBSOCKET_LIMIT);
        assert!(on_the_wire < WEBSOCKET_LIMIT, "{on_the_wire} bytes");
        if members == 100 {
            assert!(
                welcome < WEBSOCKET_LIMIT,
                "welcome too big: {welcome} bytes"
            );
        }
    }
}
