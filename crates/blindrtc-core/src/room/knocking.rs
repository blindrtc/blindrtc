//! SPEC.md §4.5 and §4.7: outside the group, on the way in. A client knocks and
//! waits for a Welcome or, if it is a member already, commits itself back in.

use super::group::protocol_message;
use super::{KNOCK_REPEAT_MS, Me, Output, capabilities, join_config, send};
use crate::extension::{is_vouched_for, room_extension};
use crate::link::VERSION;
use crate::lobby::{self, LobbyMessage};
use crate::wire::{LOBBY, PeerId, RoomExtension};
use crate::{CIPHERSUITE, fingerprint, random};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_traits::storage::StorageProvider as _;
use std::collections::VecDeque;

/// A member who comes back repeats its first knocks sooner: whoever was to
/// answer may be gone too, and the next one answers the next knock.
const RETURN_KNOCK_MS: u64 = 3_000;
const RETURN_KNOCKS: u32 = 5;
/// Members who came back at once and lost to one another try again at random
/// times within this.
const RETRY_WITHIN_MS: u64 = 1_000;
/// SPEC.md §4.5, step 7.
const MAX_EARLY_MESSAGES: usize = 256;

pub(super) struct Knocking {
    pub(super) bundle: KeyPackageBundle,
    pub(super) applicant: Vec<u8>,
    pub(super) knock: Vec<u8>,
    pub(super) next_knock: u64,
    pub(super) knocks: u32,
    pub(super) give_up: u64,
    /// A rejoin that is not back yet.
    pub(super) sent: Option<Rejoin>,
    /// The group's latest messages, with their senders. Those ordered between
    /// the commit that adds this client and its Welcome are for it too.
    pub(super) early: VecDeque<Early>,
}

/// What the group sent while this client waited for its Welcome.
pub(super) enum Early {
    Mls { from: PeerId, message: Vec<u8> },
    Rejoin { commit: Vec<u8> },
}

impl Early {
    /// The epoch it ends, if it is a commit. The client cannot check it, so a
    /// forged one makes it try again, which costs only time.
    fn ends(&self) -> Option<u64> {
        let bytes = match self {
            Self::Mls { message, .. } => message,
            Self::Rejoin { commit } => commit,
        };
        let message = protocol_message(bytes)?;
        (message.content_type() == ContentType::Commit).then(|| message.epoch().as_u64())
    }
}

/// This client's own commit back into the group (SPEC.md §4.7). It holds only
/// if it comes back before any other commit of the same epoch.
pub(super) struct Rejoin {
    /// Already in the epoch the commit starts.
    pub(super) group: MlsGroup,
    pub(super) from_epoch: u64,
    pub(super) sealed: Vec<u8>,
}

impl Knocking {
    pub(super) fn new(me: &Me, give_up: u64) -> Self {
        let bundle = KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .build(CIPHERSUITE, &me.provider, &me.signer, me.credential.clone())
            .expect("a KeyPackage can be made");
        Self {
            applicant: lobby::applicant_id(bundle.key_package(), me.provider.crypto()),
            knock: lobby::seal(&me.link, &lobby::knock(bundle.key_package())),
            bundle,
            next_knock: 0,
            knocks: 0,
            give_up,
            sent: None,
            early: VecDeque::new(),
        }
    }

    pub(super) fn knock(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        out.push(send(LOBBY, &self.knock));
        self.knocks += 1;
        let was_member = !me.known_members.is_empty();
        self.next_knock = now
            + if was_member && self.knocks < RETURN_KNOCKS {
                RETURN_KNOCK_MS
            } else {
                KNOCK_REPEAT_MS
            };
    }

    pub(super) fn keep(&mut self, me: &Me, early: Early, now: u64) {
        let lost = |rejoin: &mut Rejoin| early.ends() == Some(rejoin.from_epoch);
        let lost = self.sent.take_if(lost).is_some();
        if self.early.len() == MAX_EARLY_MESSAGES {
            self.early.pop_front();
        }
        self.early.push_back(early);
        if lost {
            self.start_over(me, now);
        }
    }

    /// SPEC.md §4.7: a member gave this client what it needs to commit itself
    /// back in.
    pub(super) fn rejoin(&mut self, me: &Me, group_info: &[u8], now: u64, out: &mut Vec<Output>) {
        if self.sent.is_some() {
            return;
        }
        let Some(rejoin) = make_rejoin(me, self, group_info) else {
            return;
        };
        if self
            .early
            .iter()
            .any(|early| early.ends() == Some(rejoin.from_epoch))
        {
            return self.start_over(me, now);
        }
        out.push(send(LOBBY, &rejoin.sealed));
        self.sent = Some(rejoin);
    }

    /// Knocks again soon, with a new KeyPackage.
    fn start_over(&mut self, me: &Me, now: u64) {
        let early = std::mem::take(&mut self.early);
        *self = Self::new(me, self.give_up);
        self.early = early;
        self.next_knock = now + u64::from(u16::from_be_bytes(random())) % RETRY_WITHIN_MS;
    }
}

/// SPEC.md §4.7: from a GroupInfo that passes the checks of a Welcome, the
/// external commit that puts this client back in place of its old leaf.
fn make_rejoin(me: &Me, knocking: &Knocking, group_info: &[u8]) -> Option<Rejoin> {
    let (group_info, signer) =
        lobby::open_group_info(&knocking.bundle, group_info, me.provider.crypto())?;
    let (mut group, bundle) = MlsGroup::external_commit_builder()
        .with_config(join_config())
        .build_group(&me.provider, group_info, me.credential.clone())
        .ok()?
        .leaf_node_parameters(
            LeafNodeParameters::builder()
                .with_capabilities(capabilities())
                .build(),
        )
        .load_psks(me.provider.storage())
        .ok()?
        .build(me.provider.rand(), me.provider.crypto(), &me.signer, |_| {
            true
        })
        .ok()?
        .finalize(&me.provider)
        .ok()?;
    let helper = group
        .member_at(signer)
        .map(|member| fingerprint(&member.signature_key))
        .filter(|helper| *helper != me.fingerprint());
    let trusted = the_room(me, group.extensions()).is_some_and(|room| {
        helper.is_some_and(|helper| {
            room.admins.contains(&helper) || me.known_members.contains(&helper)
        })
    });
    if !trusted {
        group
            .delete(me.provider.storage())
            .expect("memory storage deletes");
        return None;
    }
    let commit = bundle
        .into_commit()
        .tls_serialize_detached()
        .expect("a commit serializes");
    Some(Rejoin {
        from_epoch: group.epoch().as_u64() - 1,
        sealed: lobby::seal(&me.link, &LobbyMessage::Rejoin { commit }),
        group,
    })
}

/// SPEC.md §4.5, step 6: the group's room extension, if it is one for the link.
/// It says who the admins are, not that any of them had a hand in this group:
/// for that, look at who signed.
fn the_room(me: &Me, extensions: &Extensions<GroupContext>) -> Option<RoomExtension> {
    room_extension(extensions).filter(|room| {
        room.v == VERSION
            && room.mode == me.link.mode
            && is_vouched_for(room, &me.link, me.provider.crypto())
    })
}

/// SPEC.md §4.5, step 6. A Welcome that fails a check is ignored, and the
/// KeyPackage that openmls deleted while reading it is put back, so the real
/// Welcome can still be read.
pub(super) fn accept_welcome(me: &Me, knocking: &Knocking, welcome: &[u8]) -> Option<MlsGroup> {
    let restore = || {
        let hash_ref = knocking
            .bundle
            .key_package()
            .hash_ref(me.provider.crypto())
            .expect("the ciphersuite's hash works");
        me.provider
            .storage()
            .write_key_package(&hash_ref, &knocking.bundle)
            .expect("memory storage writes");
    };
    let welcome = match MlsMessageIn::tls_deserialize_exact(welcome).ok()?.extract() {
        MlsMessageBodyIn::Welcome(welcome) => welcome,
        _ => return None,
    };
    let Ok(staged) = StagedWelcome::new_from_welcome(&me.provider, &join_config(), welcome, None)
    else {
        restore();
        return None;
    };
    let from_an_admin = the_room(me, staged.group_context().extensions()).is_some_and(|room| {
        staged.welcome_sender().is_ok_and(|sender| {
            let sender = fingerprint(sender.signature_key().as_slice());
            room.admins.contains(&sender)
        })
    });
    if !from_an_admin {
        restore();
        return None;
    }
    match staged.into_group(&me.provider) {
        Ok(group) => Some(group),
        Err(_) => {
            restore();
            None
        }
    }
}
