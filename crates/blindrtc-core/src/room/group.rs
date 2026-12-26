//! SPEC.md §4.6 and §4.7: a member inside the group. It admits and removes
//! members, helps those who come back, and checks every commit before it
//! merges it.

use super::presence::Presence;
use super::{
    End, Epoch, Event, HELP_MS, LEAVE_WITHIN_MS, MAX_OUTBOX, Me, Member, NEXT_REFRESHER_MS, Output,
    REFRESH_AFTER_MS, ToSave, send, send_to,
};
use crate::extension::{extensions_of, room_extension, with_admins};
use crate::lobby::{self, LobbyMessage};
use crate::media::session::{Command, Media, Signal};
use crate::rules;
use crate::wire::{
    GroupMessage, LOBBY, MAX_CHAT_CHARS, MAX_GROUP_MESSAGE_BYTES, MAX_KEY_PACKAGE_BYTES, MLS,
    PeerId, RoomExtension, Track, decode, encode,
};
use crate::{base64url, fingerprint, name, random, safety_code, sframe_base_key};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) struct InRoom {
    pub(super) group: MlsGroup,
    epoch_since: u64,
    applicants: Vec<Applicant>,
    pending: Option<Pending>,
    /// Members who came back and wait for this member to help them.
    returning: VecDeque<Returning>,
    /// How often each member's KeyPackage knocked in this epoch.
    return_knocks: HashMap<Vec<u8>, usize>,
    /// Until when the one helped last may take to rejoin.
    helping_until: Option<u64>,
    /// Members that said `leaving` and are still in the group.
    leaving: HashSet<u32>,
    /// Set once this member wants to leave: when it does so at the latest.
    leave_by: Option<u64>,
    pub(super) ended: Option<End>,
    presence: Presence,
    media: Media,
    /// What this member said and has not heard back.
    outbox: VecDeque<Said>,
    /// After a drop: how many missed messages are still to come. Until then
    /// this member sends nothing to the group, as it is behind.
    missed: Option<u64>,
    /// What to commit once nothing is missed.
    postponed: Option<Intent>,
}

struct Said {
    /// None if it waits to be sent.
    sent: Option<Vec<u8>>,
    message: GroupMessage,
}

struct Returning {
    leaf: u32,
    peer: PeerId,
    key_package: KeyPackage,
}

struct Applicant {
    id: Vec<u8>,
    peer: PeerId,
    name: String,
    key_package: KeyPackage,
    /// To this member, since it is an admin.
    shown: bool,
}

impl Applicant {
    fn knock(&self) -> Output {
        let leaf = self.key_package.leaf_node();
        Output::Event(Event::Knock {
            applicant: self.id.clone(),
            name: self.name.clone(),
            fingerprint: fingerprint(leaf.signature_key().as_slice()),
        })
    }
}

/// A commit sent but not merged: it is merged only if it comes back first
/// (SPEC.md §4.6). If another commit wins, the intent is tried again; without
/// one, whatever led to the commit still does.
struct Pending {
    commit: Vec<u8>,
    /// Whom the commit admits, and the connection they knocked from.
    welcome: Option<(PeerId, LobbyMessage)>,
    removed: Vec<u32>,
    intent: Option<Intent>,
}

#[derive(Clone)]
enum Intent {
    Admit(Vec<u8>),
    Remove(Vec<u32>),
    SetAdmin { leaf: u32, admin: bool },
}

impl InRoom {
    pub(super) fn start(me: &Me, group: MlsGroup, now: u64, out: &mut Vec<Output>) -> Box<Self> {
        let mut room = Box::new(Self {
            group,
            epoch_since: now,
            applicants: Vec::new(),
            pending: None,
            returning: VecDeque::new(),
            return_knocks: HashMap::new(),
            helping_until: None,
            leaving: HashSet::new(),
            leave_by: None,
            ended: None,
            presence: Presence::default(),
            media: Media::new(me.link.mode),
            outbox: VecDeque::new(),
            missed: None,
            postponed: None,
        });
        room.expect_everyone(now);
        room.say_here(me, Vec::new(), out);
        room.report(me, &[], out);
        room
    }

    /// The new epoch, to the application, the media layer and tab storage.
    /// `removed` are the leaves the commit that made it removed.
    fn report(&mut self, me: &Me, removed: &[u32], out: &mut Vec<Output>) {
        let epoch = self.epoch(me);
        let members: Vec<u32> = epoch.members.iter().map(|member| member.leaf).collect();
        let commands = self.media.epoch(
            epoch.number,
            epoch.sframe_base_key,
            epoch.leaf,
            &members,
            removed,
        );
        out.push(Output::Event(Event::Epoch(epoch)));
        self.save(me, out);
        self.carry_out(me, commands, out);
    }

    pub(super) fn save(&self, me: &Me, out: &mut Vec<Output>) {
        let members = self.members();
        let saved = ToSave {
            link: me.link.token(),
            name: &me.name,
            key: &me.signer,
            room: base64url(&self.extension().map_or(Vec::new(), |room| encode(&room))),
            members: members.iter().map(|member| base64url(member)).collect(),
            token: me.token.map(|token| base64url(&token)),
            password: &me.password,
        };
        out.push(Output::Save(
            serde_json::to_string(&saved).expect("saved state serializes"),
        ));
    }

    fn carry_out(&mut self, me: &Me, commands: Vec<Command>, out: &mut Vec<Output>) {
        for command in commands {
            match command {
                Command::Send(message) => self.send_group_message(me, &message, out),
                Command::Greet { peer } => {
                    let bytes = self.encrypt(me, &here(me, Vec::new()));
                    out.push(send_to(peer, MLS, &bytes));
                }
                command => out.push(Output::Media(command)),
            }
        }
    }

    /// Which connection this member has and which slots carry media (SPEC.md
    /// §3.4), and whose the same is missing here.
    pub(super) fn say_here(&mut self, me: &Me, missing: Vec<u32>, out: &mut Vec<Output>) {
        self.send_group_message(me, &here(me, missing), out);
    }

    pub(super) fn signal(&mut self, me: &Me, to: u32, signal: Signal, out: &mut Vec<Output>) {
        let commands = self.media.signal(to, signal);
        self.carry_out(me, commands, out);
    }

    pub(super) fn sfu_tracks(&mut self, me: &Me, tracks: Vec<Track>, out: &mut Vec<Output>) {
        let commands = self.media.sfu_tracks(tracks);
        self.carry_out(me, commands, out);
    }

    pub(super) fn close_media(&mut self, out: &mut Vec<Output>) {
        out.extend(self.media.reset().into_iter().map(Output::Media));
    }

    pub(super) fn on_knock(
        &mut self,
        me: &Me,
        from: PeerId,
        key_package: &[u8],
        now: u64,
        out: &mut Vec<Output>,
    ) {
        // One of the messages this member missed can be from who left since.
        if !me.peers.contains(&from) || key_package.len() > MAX_KEY_PACKAGE_BYTES {
            return;
        }
        let crypto = me.provider.crypto();
        let Ok(key_package) = lobby::read_key_package(key_package, crypto) else {
            return;
        };
        let id = lobby::applicant_id(&key_package, crypto);
        let signature_key = key_package.leaf_node().signature_key().as_slice();
        let member = self
            .group
            .members()
            .find(|member| member.signature_key == signature_key);
        if let Some(member) = member {
            let leaf = member.index.u32();
            self.on_return(
                me,
                Returning {
                    leaf,
                    peer: from,
                    key_package,
                },
                id,
                now,
                out,
            );
            return;
        }
        if self.applicants.iter().any(|known| known.id == id) {
            return;
        }
        let Some(name) = name::of(key_package.leaf_node().credential()) else {
            return;
        };
        self.keep_applicants(|known| known.peer != from, out);
        let applicant = Applicant {
            id,
            peer: from,
            name,
            key_package,
            shown: self.i_am_admin(me),
        };
        if applicant.shown {
            out.push(applicant.knock());
        }
        self.applicants.push(applicant);
    }

    fn keep_applicants(&mut self, waits: impl Fn(&Applicant) -> bool, out: &mut Vec<Output>) {
        for gone in self.applicants.extract_if(.., |known| !waits(known)) {
            if gone.shown {
                let applicant = gone.id;
                out.push(Output::Event(Event::KnockGone { applicant }));
            }
        }
    }

    /// SPEC.md §4.5: whoever became an admin has not seen who is waiting.
    fn show_applicants(&mut self, me: &Me, out: &mut Vec<Output>) {
        let admin = self.i_am_admin(me);
        for applicant in &mut self.applicants {
            if admin && !applicant.shown {
                out.push(applicant.knock());
            }
            applicant.shown = admin;
        }
    }

    /// SPEC.md §4.7: the first knock is for the connected admin with the lowest
    /// leaf, each repeat for the next, and then for the other members.
    fn on_return(
        &mut self,
        me: &Me,
        returning: Returning,
        id: Vec<u8>,
        now: u64,
        out: &mut Vec<Output>,
    ) {
        let own = self.group.own_leaf_index().u32();
        if returning.leaf == own {
            return;
        }
        let mut helpers = self.connected(me);
        helpers.retain(|helper| *helper != returning.leaf);
        helpers.sort_by_key(|helper| !self.is_admin(*helper));
        let knocks = self.return_knocks.entry(id).or_default();
        *knocks += 1;
        if helpers[(*knocks - 1) % helpers.len()] == own {
            self.returning.retain(|other| other.leaf != returning.leaf);
            self.returning.push_back(returning);
            self.help_next(me, now, out);
        }
    }

    /// Gives a member who came back what it needs to commit its own rejoin.
    /// This changes nothing in the group, so it does no harm if it is lost,
    /// comes twice or answers a replayed knock. One at a time: of rejoins made
    /// in the same epoch only one holds, and the others are wasted.
    fn help_next(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        if self.missed.is_some() || self.helping_until.is_some_and(|until| now < until) {
            return;
        }
        self.helping_until = None;
        let Some(Returning {
            peer, key_package, ..
        }) = self.returning.pop_front()
        else {
            return;
        };
        self.helping_until = Some(now + HELP_MS);
        let crypto = me.provider.crypto();
        let group_info = self
            .group
            .export_group_info(crypto, &me.signer, true)
            .expect("a member can export its group's info");
        let message = lobby::seal_group_info(&key_package, &group_info, crypto);
        out.push(send_to(peer, LOBBY, &lobby::seal(&me.link, &message)));
    }

    pub(super) fn admit(&mut self, me: &Me, applicant: Vec<u8>, out: &mut Vec<Output>) {
        if self.pending.is_some() {
            return;
        }
        let Some(known) = self.applicants.iter().find(|known| known.id == applicant) else {
            return;
        };
        let (key_package, peer) = (known.key_package.clone(), known.peer);
        self.propose(
            me,
            vec![],
            Some((key_package, peer)),
            None,
            Some(Intent::Admit(applicant)),
            out,
        );
    }

    pub(super) fn remove(&mut self, me: &Me, leaves: Vec<u32>, out: &mut Vec<Output>) {
        let intent = Intent::Remove(leaves.clone());
        self.remove_for(me, &leaves, Some(intent), out);
    }

    fn remove_for(
        &mut self,
        me: &Me,
        leaves: &[u32],
        intent: Option<Intent>,
        out: &mut Vec<Output>,
    ) {
        if self.pending.is_some() {
            return;
        }
        let removed: Vec<_> = self
            .group
            .members()
            .filter(|member| leaves.contains(&member.index.u32()))
            .collect();
        if removed.is_empty() {
            return;
        }
        let gone: Vec<_> = removed
            .iter()
            .map(|member| fingerprint(&member.signature_key))
            .collect();
        let admins = self.admins();
        let remaining: Vec<_> = admins
            .iter()
            .filter(|admin| !gone.contains(admin))
            .copied()
            .collect();
        let extensions =
            (remaining.len() < admins.len()).then(|| self.extension_with(me, remaining));
        let leaves = removed.iter().map(|member| member.index).collect();
        self.propose(me, leaves, None, extensions, intent, out);
    }

    pub(super) fn set_admin(&mut self, me: &Me, leaf: u32, admin: bool, out: &mut Vec<Output>) {
        if self.pending.is_some() {
            return;
        }
        let Some(member) = self.group.member_at(LeafNodeIndex::new(leaf)) else {
            return;
        };
        let target = fingerprint(&member.signature_key);
        let mut admins = self.admins();
        if admins.contains(&target) == admin {
            return;
        }
        if admin {
            admins.push(target);
        } else {
            admins.retain(|known| *known != target);
        }
        let extensions = self.extension_with(me, admins);
        self.propose(
            me,
            vec![],
            None,
            Some(extensions),
            Some(Intent::SetAdmin { leaf, admin }),
            out,
        );
    }

    /// SPEC.md §4.5: an admin that would leave the group without admins first
    /// makes the member with the lowest leaf index an admin.
    pub(super) fn leave(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        self.leave_by.get_or_insert(now + LEAVE_WITHIN_MS);
        if self.pending.is_some() || self.missed.is_some() {
            return;
        }
        let mine = fingerprint(me.signer.public());
        let admins = self.admins();
        let successor = self
            .group
            .members()
            .filter(|member| member.index != self.group.own_leaf_index())
            .min_by_key(|member| member.index.u32());
        if admins == [mine]
            && let Some(successor) = successor
        {
            let admins = vec![mine, fingerprint(&successor.signature_key)];
            let extensions = self.extension_with(me, admins);
            self.propose(me, vec![], None, Some(extensions), None, out);
            if self.pending.is_some() {
                return;
            }
        }
        self.send_group_message(me, &GroupMessage::Leaving, out);
        self.ended = Some(End::Left);
    }

    pub(super) fn chat(&mut self, me: &Me, text: String, out: &mut Vec<Output>) {
        let id = random();
        self.send_group_message(me, &GroupMessage::Chat { id, text }, out);
    }

    pub(super) fn app(&mut self, me: &Me, kind: String, data: Vec<u8>, out: &mut Vec<Output>) {
        self.send_group_message(me, &GroupMessage::App { kind, data }, out);
    }

    /// Sends a commit, unless the others would refuse it (SPEC.md §4.6).
    fn propose(
        &mut self,
        me: &Me,
        removals: Vec<LeafNodeIndex>,
        added: Option<(KeyPackage, PeerId)>,
        extensions: Option<Extensions<GroupContext>>,
        intent: Option<Intent>,
        out: &mut Vec<Output>,
    ) {
        if self.missed.is_some() {
            return;
        }
        let adds = added
            .iter()
            .map(|(key_package, _)| key_package.clone())
            .collect();
        let removed = removals.iter().map(|leaf| leaf.u32()).collect();
        let Some(bundle) = commit(me, &mut self.group, removals, adds, extensions) else {
            return;
        };
        let own = self.group.own_leaf_index();
        let staged = self.group.pending_commit().expect("a commit was staged");
        if !rules::allowed(&self.group, own, staged, &me.link, me.provider.crypto()) {
            self.group
                .clear_pending_commit(me.provider.storage())
                .expect("a pending commit clears");
            return;
        }
        let (commit, welcome, _) = bundle.into_messages();
        let commit = commit
            .tls_serialize_detached()
            .expect("a commit serializes");
        let welcome = welcome.zip(added).map(|(welcome, (key_package, peer))| {
            let message = lobby::welcome(&key_package, &welcome, me.provider.crypto());
            (peer, message)
        });
        out.push(send(MLS, &commit));
        self.pending = Some(Pending {
            commit,
            welcome,
            removed,
            intent,
        });
    }

    pub(super) fn on_mls(
        &mut self,
        me: &Me,
        from: PeerId,
        message: &[u8],
        now: u64,
        out: &mut Vec<Output>,
    ) {
        if me.peer == Some(from) {
            return self.on_own(me, message, now, out);
        }
        // Whatever is not encrypted belongs in the lobby, sealed.
        let Some(message @ ProtocolMessage::PrivateMessage(_)) = protocol_message(message) else {
            return;
        };
        let Ok(processed) = self.group.process_message(&me.provider, message) else {
            return;
        };
        let Sender::Member(sender) = *processed.sender() else {
            return;
        };
        match processed.into_content() {
            ProcessedMessageContent::ApplicationMessage(message) => {
                let message = message.into_bytes();
                if message.len() <= MAX_GROUP_MESSAGE_BYTES
                    && let Some(message) = decode(&message)
                {
                    self.on_group_message(me, sender.u32(), message, now, out);
                }
            }
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                let crypto = me.provider.crypto();
                if rules::allowed(&self.group, sender, &staged, &me.link, crypto) {
                    self.apply(me, *staged, End::Removed, now, out);
                }
            }
            _ => {}
        }
    }

    fn on_group_message(
        &mut self,
        me: &Me,
        leaf: u32,
        message: GroupMessage,
        now: u64,
        out: &mut Vec<Output>,
    ) {
        match message {
            GroupMessage::Chat { id, text } => {
                if text.chars().count() <= MAX_CHAT_CHARS {
                    out.push(Output::Event(Event::Chat { leaf, id, text }));
                }
            }
            GroupMessage::App { kind, data } => {
                out.push(Output::Event(Event::App { leaf, kind, data }));
            }
            GroupMessage::Leaving => {
                self.leaving.insert(leaf);
                self.maintain(me, out);
            }
            message => {
                if let GroupMessage::Here { peer, .. } = message {
                    self.presence.heard(leaf, peer, &me.peers, now);
                }
                let commands = self.media.message(leaf, message);
                self.carry_out(me, commands, out);
            }
        }
    }

    /// What this member sent, at its place in the order: a commit holds now.
    fn on_own(&mut self, me: &Me, message: &[u8], now: u64, out: &mut Vec<Output>) {
        let said = |said: &Said| said.sent.as_deref() == Some(message);
        if let Some(index) = self.outbox.iter().position(said) {
            self.outbox.remove(index);
        }
        let Some(pending) = self.pending.take_if(|pending| pending.commit == message) else {
            return;
        };
        self.group
            .merge_pending_commit(&me.provider)
            .expect("a pending commit merges");
        if let Some((peer, welcome)) = pending.welcome {
            out.push(send_to(peer, LOBBY, &lobby::seal(&me.link, &welcome)));
        }
        self.after_commit(me, &pending.removed, None, now, out);
    }

    /// SPEC.md §4.7: a member who came back replaces its own leaf.
    pub(super) fn on_rejoin(&mut self, me: &Me, commit: &[u8], now: u64, out: &mut Vec<Output>) {
        let Some(message @ ProtocolMessage::PublicMessage(_)) = protocol_message(commit) else {
            return;
        };
        let Ok(processed) = self.group.process_message(&me.provider, message) else {
            return;
        };
        let from_outside = matches!(processed.sender(), Sender::NewMemberCommit);
        let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
            return;
        };
        if from_outside && rules::allowed_rejoin(&self.group, &staged) {
            self.apply(me, *staged, End::Replaced, now, out);
        }
    }

    /// Merges someone else's commit. `removed_as` is how it ends this member's
    /// session if it removes this member.
    fn apply(
        &mut self,
        me: &Me,
        staged: StagedCommit,
        removed_as: End,
        now: u64,
        out: &mut Vec<Output>,
    ) {
        if staged.self_removed() {
            self.ended = Some(removed_as);
            return;
        }
        let removed: Vec<_> = staged
            .remove_proposals()
            .map(|remove| remove.remove_proposal().removed().u32())
            .collect();
        let lost = self.give_up_commit(me);
        self.group
            .merge_staged_commit(&me.provider, staged)
            .expect("a processed commit merges");
        self.after_commit(me, &removed, lost, now, out);
    }

    /// The commit this member sent will not hold. Returns what it was for.
    fn give_up_commit(&mut self, me: &Me) -> Option<Intent> {
        let pending = self.pending.take()?;
        self.group
            .clear_pending_commit(me.provider.storage())
            .expect("a pending commit clears");
        pending.intent
    }

    fn after_commit(
        &mut self,
        me: &Me,
        removed: &[u32],
        lost: Option<Intent>,
        now: u64,
        out: &mut Vec<Output>,
    ) {
        // A removed leaf's index may now hold someone else, a rejoined member
        // included: what was known about the old one no longer applies.
        for leaf in removed {
            self.presence.forget(*leaf);
            self.leaving.remove(leaf);
        }
        let members: Vec<_> = self.group.members().collect();
        self.keep_applicants(
            |applicant| {
                let key = applicant.key_package.leaf_node().signature_key().as_slice();
                !members.iter().any(|member| member.signature_key == key)
            },
            out,
        );
        self.returning.retain(|returning| {
            let key = returning.key_package.leaf_node().signature_key().as_slice();
            !removed.contains(&returning.leaf)
                && members.iter().any(|member| member.signature_key == key)
        });
        self.return_knocks.clear();
        self.epoch_since = now;
        self.helping_until = None;
        self.expect_everyone(now);
        self.report(me, removed, out);
        self.show_applicants(me, out);
        if self.missed.is_some() {
            self.postponed = lost.or(self.postponed.take());
        } else {
            self.go_on(me, lost, now, out);
        }
    }

    /// Does what waited for the last commit, or for what was missed.
    fn go_on(&mut self, me: &Me, lost: Option<Intent>, now: u64, out: &mut Vec<Output>) {
        match lost {
            Some(Intent::Admit(applicant)) => self.admit(me, applicant, out),
            Some(Intent::Remove(leaves)) => self.remove(me, leaves, out),
            Some(Intent::SetAdmin { leaf, admin }) => self.set_admin(me, leaf, admin, out),
            None => {}
        }
        if self.leave_by.is_some() {
            self.leave(me, now, out);
        } else {
            self.maintain(me, out);
            if self.pending.is_none() {
                self.help_next(me, now, out);
            }
        }
    }

    /// A connection entered the room or left it; `me.peers` says so already.
    pub(super) fn on_peers(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        self.keep_applicants(|applicant| me.peers.contains(&applicant.peer), out);
        self.presence.update(&me.peers, now);
        self.maintain(me, out);
    }

    /// The connection `peer` goes on after a drop.
    pub(super) fn on_returned(&mut self, me: &Me, peer: PeerId, out: &mut Vec<Output>) {
        let commands = self.media.returned(peer);
        self.carry_out(me, commands, out);
    }

    /// SPEC.md §4.7: the connection is back, but not yet what it missed.
    pub(super) fn wait_for_missed(&mut self) {
        self.missed = Some(u64::MAX);
    }

    /// This member goes on as the same connection, and `missed` messages
    /// follow.
    pub(super) fn resume(&mut self, me: &Me, missed: u64, now: u64, out: &mut Vec<Output>) {
        self.missed = Some(missed);
        self.keep_applicants(|applicant| me.peers.contains(&applicant.peer), out);
        self.presence.update(&me.peers, now);
        let commands = self.media.reopen();
        self.carry_out(me, commands, out);
        if missed == 0 {
            self.caught_up(me, now, out);
        }
    }

    /// After every message the server delivers.
    pub(super) fn delivered(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        if let Some(missed) = &mut self.missed {
            *missed -= 1;
            if *missed == 0 && self.ended.is_none() {
                self.caught_up(me, now, out);
            }
        }
    }

    /// Whatever has not come back by now never reached the server. It is said
    /// again, encrypted anew: the others may be too far ahead to read the old.
    fn caught_up(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        self.missed = None;
        self.media.caught_up();
        for said in std::mem::take(&mut self.outbox) {
            self.send_group_message(me, &said.message, out);
        }
        let intent = self.give_up_commit(me).or(self.postponed.take());
        self.go_on(me, intent, now, out);
    }

    fn expect_everyone(&mut self, now: u64) {
        let own = self.group.own_leaf_index();
        let others = self.group.members().filter(|member| member.index != own);
        self.presence
            .expect(others.map(|other| other.index.u32()), now);
    }

    pub(super) fn next_deadline(&self, me: &Me) -> Option<u64> {
        if self.missed.is_some() {
            return self.leave_by;
        }
        let presence = self.presence.next_deadline();
        let refresh = self.refresh_at(me);
        [presence, self.helping_until, refresh, self.leave_by]
            .into_iter()
            .flatten()
            .min()
    }

    pub(super) fn tick(&mut self, me: &Me, now: u64, out: &mut Vec<Output>) {
        if self.leave_by.is_some_and(|at| at <= now) {
            self.ended = Some(End::Left);
            return;
        }
        if self.missed.is_some() {
            return;
        }
        let missing = self.presence.tick(now);
        if !missing.is_empty() {
            self.say_here(me, missing, out);
        }
        self.maintain(me, out);
        if self.refresh_at(me).is_some_and(|at| at <= now) {
            self.propose(me, vec![], None, None, None, out);
        }
        self.help_next(me, now, out);
    }

    /// SPEC.md §4.6: when this member refreshes the keys, if nobody commits
    /// before. The turn passes on with each epoch.
    fn refresh_at(&self, me: &Me) -> Option<u64> {
        if self.pending.is_some() {
            return None;
        }
        let own = self.group.own_leaf_index().u32();
        let connected = self.connected(me);
        let position = connected.iter().position(|leaf| *leaf == own)?;
        let turn = (self.group.epoch().as_u64() % connected.len() as u64) as usize;
        let before_own = (position + connected.len() - turn) % connected.len();
        Some(self.epoch_since + REFRESH_AFTER_MS + before_own as u64 * NEXT_REFRESHER_MS)
    }

    /// Removes members who left or are gone (SPEC.md §4.5), if this member is
    /// the one to do it.
    fn maintain(&mut self, me: &Me, out: &mut Vec<Output>) {
        if self.pending.is_some() {
            return;
        }
        let own = self.group.own_leaf_index().u32();
        let connected = self.connected(me);
        let admins = self.admins();
        let leaving_or_gone: Vec<_> = self
            .leaving
            .iter()
            .copied()
            .chain(self.presence.gone())
            .collect();
        let remover = self
            .group
            .members()
            .filter(|member| connected.contains(&member.index.u32()))
            .filter(|member| !leaving_or_gone.contains(&member.index.u32()))
            .filter(|member| admins.contains(&fingerprint(&member.signature_key)))
            .map(|member| member.index.u32())
            .min();
        if !leaving_or_gone.is_empty() && remover == Some(own) {
            self.remove_for(me, &leaving_or_gone, None, out);
        }
    }

    /// The leaves with a connection, lowest first: this member's, and those
    /// whose latest `here` names one that is in the room.
    fn connected(&self, me: &Me) -> Vec<u32> {
        let own = self.group.own_leaf_index().u32();
        let mut leaves: Vec<_> = self
            .group
            .members()
            .map(|member| member.index.u32())
            .filter(|leaf| *leaf == own || self.presence.is_connected(*leaf, &me.peers))
            .collect();
        leaves.sort_unstable();
        leaves
    }

    fn send_group_message(&mut self, me: &Me, message: &GroupMessage, out: &mut Vec<Output>) {
        let mut sent = None;
        if self.missed.is_none() {
            let bytes = self.encrypt(me, message);
            out.push(send(MLS, &bytes));
            sent = Some(bytes);
        }
        // A signal lost with the connection was for one that opens again.
        let is_signal = matches!(
            message,
            GroupMessage::Offer { .. } | GroupMessage::Answer { .. } | GroupMessage::Ice { .. }
        );
        if sent.is_none() || !is_signal {
            if self.outbox.len() == MAX_OUTBOX {
                self.outbox.pop_front();
            }
            let message = message.clone();
            self.outbox.push_back(Said { sent, message });
        }
    }

    fn encrypt(&mut self, me: &Me, message: &GroupMessage) -> Vec<u8> {
        self.group
            .create_message(&me.provider, &me.signer, &encode(message))
            .expect("a member can send")
            .tls_serialize_detached()
            .expect("a message serializes")
    }

    pub(super) fn extension(&self) -> Option<RoomExtension> {
        room_extension(self.group.extensions())
    }

    fn extension_with(&self, me: &Me, admins: Vec<[u8; 32]>) -> Extensions<GroupContext> {
        let room = self.extension().expect("every commit keeps the extension");
        extensions_of(&with_admins(&room, admins, &me.link, &me.signer))
    }

    /// Their fingerprints.
    pub(super) fn members(&self) -> Vec<[u8; 32]> {
        let members = self.group.members();
        members
            .map(|member| fingerprint(&member.signature_key))
            .collect()
    }

    fn admins(&self) -> Vec<[u8; 32]> {
        self.extension().map_or(Vec::new(), |room| room.admins)
    }

    fn is_admin(&self, leaf: u32) -> bool {
        let member = self.group.member_at(LeafNodeIndex::new(leaf));
        member.is_some_and(|member| self.admins().contains(&fingerprint(&member.signature_key)))
    }

    fn i_am_admin(&self, me: &Me) -> bool {
        self.admins().contains(&fingerprint(me.signer.public()))
    }

    fn epoch(&self, me: &Me) -> Epoch {
        let admins = self.admins();
        Epoch {
            number: self.group.epoch().as_u64(),
            leaf: self.group.own_leaf_index().u32(),
            safety_code: safety_code(&self.group),
            sframe_base_key: sframe_base_key(&self.group, me.provider.crypto())
                .expect("the group is active"),
            members: self
                .group
                .members()
                .map(|member| {
                    let fingerprint = fingerprint(&member.signature_key);
                    Member {
                        leaf: member.index.u32(),
                        name: name::of(&member.credential).unwrap_or_default(),
                        fingerprint,
                        admin: admins.contains(&fingerprint),
                    }
                })
                .collect(),
        }
    }
}

fn commit(
    me: &Me,
    group: &mut MlsGroup,
    removals: Vec<LeafNodeIndex>,
    adds: Vec<KeyPackage>,
    extensions: Option<Extensions<GroupContext>>,
) -> Option<CommitMessageBundle> {
    let mut builder = group
        .commit_builder()
        .propose_removals(removals)
        .propose_adds(adds);
    if let Some(extensions) = extensions {
        builder = builder.propose_group_context_extensions(extensions).ok()?;
    }
    builder
        .load_psks(me.provider.storage())
        .ok()?
        .build(me.provider.rand(), me.provider.crypto(), &me.signer, |_| {
            true
        })
        .ok()?
        .stage_commit(&me.provider)
        .ok()
}

/// SPEC.md §3.4
fn here(me: &Me, missing: Vec<u32>) -> GroupMessage {
    let peer = me.peer.expect("a member has entered the room");
    GroupMessage::Here {
        peer,
        slots: me.slots,
        missing,
    }
}

pub(super) fn protocol_message(bytes: &[u8]) -> Option<ProtocolMessage> {
    MlsMessageIn::tls_deserialize_exact(bytes)
        .ok()?
        .try_into_protocol_message()
        .ok()
}
