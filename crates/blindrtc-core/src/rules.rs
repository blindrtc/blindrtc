//! SPEC.md §4.6: the checks every member makes before merging a commit. All
//! members check the same commits in the same order, so they reach the same
//! verdict without talking to each other. Nothing here may depend on what only
//! some members saw, such as messages from before one of them joined.

use crate::extension::{is_vouched_for, room_extension};
use crate::fingerprint;
use crate::link::{Link, Mode};
use crate::name;
use openmls::prelude::*;

const MAX_P2P_MEMBERS: usize = 4;

pub(crate) fn allowed(
    group: &MlsGroup,
    committer: LeafNodeIndex,
    staged: &StagedCommit,
    link: &Link,
    crypto: &impl OpenMlsCrypto,
) -> bool {
    let Some(committer) = group.member_at(committer) else {
        return false;
    };
    let before = room_extension(group.extensions());
    let after = room_extension(staged.group_context().extensions());
    let (Some(before), Some(after)) = (before, after) else {
        return false;
    };
    if (after.v, after.mode) != (before.v, before.mode) {
        return false;
    }
    let committer_is_admin = before
        .admins
        .contains(&fingerprint(&committer.signature_key));

    let mut adds = Vec::new();
    let mut removed = Vec::new();
    let mut changes_extensions = false;
    for queued in staged.queued_proposals() {
        match queued.proposal() {
            Proposal::Add(add) => match name::of(add.key_package().leaf_node().credential()) {
                Some(_) => adds.push(add.key_package()),
                None => return false,
            },
            Proposal::Remove(remove) => match group.member_at(remove.removed()) {
                Some(member) => removed.push(member),
                None => return false,
            },
            Proposal::GroupContextExtensions(_) => changes_extensions = true,
            _ => return false,
        }
    }
    let is_refresh = adds.is_empty() && removed.is_empty() && !changes_extensions;
    if !committer_is_admin && !is_refresh {
        return false;
    }

    let removed_admin_stays = removed
        .iter()
        .any(|member| after.admins.contains(&fingerprint(&member.signature_key)));
    if removed_admin_stays || after.admins.is_empty() {
        return false;
    }

    if after != before && !is_vouched_for(&after, link, crypto) {
        return false;
    }

    let members_after = group.members().count() - removed.len() + adds.len();
    after.mode != Mode::P2P || members_after <= MAX_P2P_MEMBERS
}

/// A rejoin (SPEC.md §4.7): an external commit that only replaces the leaf of
/// the same signature key and credential. One that removes nobody would make a
/// member that no admin admitted.
pub(crate) fn allowed_rejoin(group: &MlsGroup, staged: &StagedCommit) -> bool {
    let mut removed = None;
    for queued in staged.queued_proposals() {
        match queued.proposal() {
            Proposal::ExternalInit(_) => {}
            Proposal::Remove(remove) if removed.is_none() => {
                removed = group.member_at(remove.removed());
            }
            _ => return false,
        }
    }
    let (Some(removed), Some(leaf)) = (removed, staged.update_path_leaf_node()) else {
        return false;
    };
    leaf.signature_key().as_slice() == removed.signature_key
        && *leaf.credential() == removed.credential
}
