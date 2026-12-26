//! SPEC.md §4.2 and §4.6: the room extension, and the grants that lead from
//! the link's pin to each admin.

use crate::fingerprint;
use crate::link::{Link, Mode, VERSION};
use crate::wire::{Grant, MAX_GRANTS, RoomExtension, decode, encode};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::signatures::Signer as _;
use std::collections::HashSet;

pub(crate) const ROOM_EXTENSION: u16 = 0xFB01;
const GRANT_LABEL: &[u8] = b"blindrtc v1 admin";

pub(crate) fn room_extension(extensions: &Extensions<GroupContext>) -> Option<RoomExtension> {
    decode(&extensions.unknown(ROOM_EXTENSION)?.0)
}

/// The group context extensions of a room: the room extension, and the
/// required capability that makes every member support it.
pub(crate) fn extensions_of(room: &RoomExtension) -> Extensions<GroupContext> {
    Extensions::from_vec(vec![
        Extension::Unknown(ROOM_EXTENSION, UnknownExtension(encode(room))),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(ROOM_EXTENSION)],
            &[],
            &[],
        )),
    ])
    .expect("the extensions are valid together")
}

pub(crate) fn new_room(mode: Mode, admin: [u8; 32]) -> RoomExtension {
    RoomExtension {
        v: VERSION,
        mode,
        admins: vec![admin],
        grants: Vec::new(),
    }
}

/// The same room with other admins. `signer`, one of its admins now, grants
/// what is missing; grants that lead to nobody any more are dropped.
pub(crate) fn with_admins(
    room: &RoomExtension,
    admins: Vec<[u8; 32]>,
    link: &Link,
    signer: &SignatureKeyPair,
) -> RoomExtension {
    let mut grants = room.grants.clone();
    for admin in &admins {
        if !link.pins(admin) && !grants.iter().any(|grant| grant.admin == *admin) {
            grants.push(Grant {
                granter_key: signer.public().to_vec(),
                admin: *admin,
                signature: signer
                    .sign(&grant_content(link, admin))
                    .expect("an ML-DSA key signs"),
            });
        }
    }
    let mut needed: HashSet<[u8; 32]> = admins.iter().copied().collect();
    let mut kept: Vec<_> = grants
        .into_iter()
        .rev()
        .filter(|grant| {
            let leads_somewhere = needed.contains(&grant.admin);
            if leads_somewhere {
                needed.insert(fingerprint(&grant.granter_key));
            }
            leads_somewhere
        })
        .collect();
    kept.reverse();
    RoomExtension {
        admins,
        grants: kept,
        ..room.clone()
    }
}

/// Whether every admin is the one the link names, or has a grant that leads
/// back to that one. A grant counts only after the one it rests on.
pub(crate) fn is_vouched_for(
    room: &RoomExtension,
    link: &Link,
    crypto: &impl OpenMlsCrypto,
) -> bool {
    let mut granted = HashSet::new();
    let grants_hold = room.grants.len() <= MAX_GRANTS
        && room.grants.iter().all(|grant| {
            let granter = fingerprint(&grant.granter_key);
            let holds = (link.pins(&granter) || granted.contains(&granter))
                && crypto
                    .verify_signature(
                        crate::CIPHERSUITE.signature_algorithm(),
                        &grant_content(link, &grant.admin),
                        &grant.granter_key,
                        &grant.signature,
                    )
                    .is_ok();
            granted.insert(grant.admin);
            holds
        });
    let mut admins = room.admins.iter();
    grants_hold && admins.all(|admin| link.pins(admin) || granted.contains(admin))
}

fn grant_content(link: &Link, admin: &[u8; 32]) -> Vec<u8> {
    [GRANT_LABEL, &link.room_id(), admin].concat()
}
