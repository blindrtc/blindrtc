//! SPEC.md §4.7: reloads, lost connections, removal after a minute and a
//! room that is gone.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::lobby::LobbyMessage;
use blindrtc_core::room::{End, Event, Input, Output, Room};
use blindrtc_core::wire::PeerId;
use common::sim::Sim;

fn room_of_three() -> (Sim, usize, usize, usize) {
    let (sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    (sim, alice, bob, carol)
}

#[test]
fn a_member_who_reloads_is_rejoined_without_an_admin_being_asked() {
    let (mut sim, alice, bob, carol) = room_of_three();
    let knocks_before = sim.knocks(alice).len();

    sim.reload(bob);

    assert!(sim.is_in(bob));
    assert_eq!(sim.knocks(alice).len(), knocks_before);
    assert_eq!(sim.names(carol), ["alice", "bob", "carol"]);
    sim.assert_one_epoch(&[alice, bob, carol]);
    sim.input(bob, Input::Chat("back".into()));
    assert_eq!(sim.chats(carol), ["back"]);
}

#[test]
fn the_only_admin_who_reloads_is_rejoined_by_a_member_and_stays_admin() {
    let (mut sim, alice, bob, carol) = room_of_three();

    sim.reload(alice);

    assert!(sim.is_in(alice));
    assert_eq!(sim.members(bob)[0], ("alice".to_owned(), true));
    sim.assert_one_epoch(&[alice, bob, carol]);
    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");
    sim.assert_one_epoch(&[alice, bob, carol, dave]);
}

#[test]
fn a_replayed_knock_pushes_nobody_out() {
    let (mut sim, alice, bob, carol) = room_of_three();
    let bob_peer = sim.peer(bob);
    let (_, knock) = sim
        .log
        .iter()
        .find(|(from, data)| *from == bob_peer && data[0] == 0x01)
        .cloned()
        .expect("bob knocked");
    let epoch = sim.epoch(alice).number;

    sim.inject("someone", knock.clone());
    sim.advance(10_000);
    sim.disconnect(bob);
    sim.inject("someone", knock);
    sim.advance(10_000);

    assert_eq!(sim.epoch(alice).number, epoch);
    assert_eq!(sim.names(carol), ["alice", "bob", "carol"]);
    assert!(sim.ended(bob).is_none());
}

#[test]
fn a_member_gone_for_a_minute_is_removed() {
    let (mut sim, alice, bob, carol) = room_of_three();

    sim.disconnect(carol);
    sim.advance(59_999);
    assert_eq!(sim.names(bob), ["alice", "bob", "carol"]);

    sim.advance(1);
    assert_eq!(sim.names(bob), ["alice", "bob"]);
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn without_a_connected_admin_nobody_is_removed() {
    let (mut sim, alice, bob, carol) = room_of_three();

    sim.disconnect(alice);
    sim.disconnect(carol);
    sim.advance(120_000);

    assert_eq!(sim.names(bob), ["alice", "bob", "carol"]);
}

#[test]
fn if_the_first_member_does_not_help_the_next_knock_reaches_another() {
    let (mut sim, alice, bob, carol) = room_of_three();
    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");
    sim.clients[alice].frozen = true;

    sim.reload(carol);
    assert!(!sim.is_in(carol));
    sim.advance(5_000);

    assert!(sim.is_in(carol));
    sim.assert_one_epoch(&[bob, carol, dave]);
}

#[test]
fn a_member_who_leaves_forgets_what_it_saved() {
    let (mut sim, _, bob, _) = room_of_three();
    assert!(sim.clients[bob].saved.is_some());

    sim.input(bob, Input::Leave);

    assert_eq!(sim.ended(bob), Some(End::Left));
    assert!(sim.clients[bob].saved.is_none());
}

#[test]
fn whoever_is_not_inside_yet_can_give_up_at_any_time() {
    let mut sim = Sim::default();
    let alice = sim.open_room("alice", Mode::SFU);
    let link = sim.clients[alice].room.link().clone();
    let (mut connecting, _) = Room::join(link, "dave");
    let outputs = connecting.handle(Input::Leave, 0);
    assert!(outputs.contains(&Output::Close));
    assert!(outputs.contains(&Output::Event(Event::Ended(End::Left))));
    assert_eq!(connecting.next_deadline(), None);

    let bob = sim.knock(alice, "bob");
    sim.input(bob, Input::Leave);
    assert_eq!(sim.ended(bob), Some(End::Left));
    assert!(
        sim.clients[alice]
            .events
            .iter()
            .any(|event| matches!(event, Event::KnockGone { .. }))
    );
}

#[test]
fn whoever_gives_up_coming_back_forgets_what_it_saved() {
    let (mut sim, alice, bob, carol) = room_of_three();
    for frozen in [alice, carol] {
        sim.clients[frozen].frozen = true;
    }
    sim.reload(bob);
    assert!(!sim.is_in(bob) && sim.clients[bob].saved.is_some());

    sim.input(bob, Input::Leave);

    assert_eq!(sim.ended(bob), Some(End::Left));
    assert!(sim.clients[bob].saved.is_none());
}

/// The commit that hands the room over cannot come back.
#[test]
fn the_last_admin_leaves_even_without_the_server() {
    let (mut sim, alice, bob, carol) = room_of_three();
    sim.clients[alice].cut_off = true;

    sim.input(alice, Input::Leave);
    assert_eq!(sim.ended(alice), None);
    sim.advance(3_000);

    assert_eq!(sim.ended(alice), Some(End::Left));
    sim.assert_one_epoch(&[bob, carol]);
}

/// SPEC.md §4.7: everyone was gone, so the server dropped the room. The
/// admin of the link's pin opens it again; someone else waits and knocks.
#[test]
fn a_room_that_is_gone_is_opened_again_by_the_admin_of_the_pin() {
    let (mut sim, alice, bob, carol) = room_of_three();
    for index in [alice, bob, carol] {
        sim.disconnect(index);
    }
    // The server holds their places for a minute.
    sim.now += 61_000;

    sim.reconnect(bob);
    sim.advance(1_000);
    assert!(sim.ended(bob).is_none());

    sim.reconnect(alice);
    assert_eq!(sim.names(alice), ["alice"]);

    sim.advance(15_000);
    sim.admit(alice, "bob");
    assert_eq!(sim.names(bob), ["alice", "bob"]);
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn whoever_opens_a_room_without_the_servers_password_is_told_so() {
    let mut sim = Sim::default();
    sim.password = "right".into();
    for password in ["", "wrong"] {
        let alice = sim.open_room_with("alice", Mode::P2P, password);
        assert_eq!(sim.ended(alice), Some(End::Denied), "{password:?}");
    }
    let alice = sim.open_room_with("alice", Mode::P2P, "right");
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    sim.assert_one_epoch(&[alice, bob]);
}

/// SPEC.md §4.7
#[test]
fn an_admin_whom_the_server_lets_open_no_room_waits_for_one_it_does() {
    let mut sim = Sim::default();
    sim.password = "right".into();
    let alice = sim.open_room_with("alice", Mode::SFU, "right");
    let bob = sim.knock(alice, "bob");
    sim.admit(alice, "bob");
    let leaf = sim.epoch(bob).leaf;
    sim.input(alice, Input::SetAdmin { leaf, admin: true });
    for index in [alice, bob] {
        sim.disconnect(index);
    }
    sim.now += 61_000;

    sim.reconnect(bob);
    sim.advance(16_000);
    assert_eq!(sim.ended(bob), None);

    sim.reload(alice);
    assert_eq!(sim.names(alice), ["alice"], "the tab kept the password");
    sim.advance(15_000);
    sim.admit(alice, "bob");
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn whoever_waits_for_a_room_that_is_gone_gives_up_after_five_minutes() {
    let (mut sim, alice, bob, carol) = room_of_three();
    for index in [alice, bob, carol] {
        sim.disconnect(index);
    }
    sim.now += 61_000;

    sim.reconnect(bob);
    sim.advance(290_000);
    assert_eq!(sim.ended(bob), None);
    sim.advance(20_000);

    assert_eq!(sim.ended(bob), Some(End::NoAnswer));
}

#[test]
fn an_applicant_whose_welcome_was_never_sent_enters_once_an_admin_is_back() {
    for alice_reloads in [false, true] {
        let (mut sim, alice, bob, carol) = room_of_three();
        let dave = sim.knock(alice, "dave");

        sim.drop_after_sending = Some((alice, 0x02));
        sim.admit(alice, "dave");
        assert_eq!(sim.names(bob), ["alice", "bob", "carol", "dave"]);
        sim.advance(15_000);
        assert!(!sim.is_in(dave), "Bob is not one he can know to trust");

        sim.come_back(alice, alice_reloads);
        sim.advance(20_000);
        assert!(sim.is_in(dave), "Alice reloads: {alice_reloads}");
        sim.assert_one_epoch(&[alice, bob, carol, dave]);
    }
}

#[test]
fn a_member_who_comes_back_and_is_gone_again_is_removed_after_a_minute() {
    let (mut sim, alice, bob, carol) = room_of_three();
    sim.forgetful = true;
    sim.disconnect(carol);

    sim.drop_after_sending = Some((carol, 0x01));
    sim.reconnect(carol);
    sim.advance(61_000);

    assert_eq!(sim.names(bob), ["alice", "bob"]);
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn two_members_who_come_back_at_once_both_enter() {
    let (mut sim, alice, bob, carol) = room_of_three();
    sim.forgetful = true;
    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");
    sim.disconnect(carol);
    sim.disconnect(dave);

    sim.inputs(vec![
        (carol, Input::Reconnected),
        (dave, Input::Reconnected),
    ]);
    sim.advance(5_000);

    assert_eq!(sim.names(bob), ["alice", "bob", "carol", "dave"]);
    sim.assert_one_epoch(&[alice, bob, carol, dave]);
}

/// Alice's commit comes at every point of Carol's return, also between the
/// GroupInfo and the commit that Carol makes from it.
#[test]
fn a_member_who_comes_back_enters_whenever_another_commit_comes_first() {
    for deliveries in 0..30 {
        let (mut sim, alice, bob, carol) = room_of_three();
        sim.forgetful = true;
        sim.disconnect(carol);
        sim.input_only(carol, Input::Reconnected);
        sim.run_some(deliveries);

        let leaf = sim.epoch(bob).leaf;
        sim.input(alice, Input::SetAdmin { leaf, admin: true });
        sim.advance(2_000);

        assert!(sim.members(alice)[1].1, "Bob is an admin");
        assert!(sim.is_in(carol), "after {deliveries} deliveries");
        sim.assert_one_epoch(&[alice, bob, carol]);
    }
}

#[test]
fn someone_who_was_removed_has_to_be_admitted_again() {
    let (mut sim, alice, bob, carol) = room_of_three();
    let saved = sim.clients[carol].saved.clone().unwrap();
    let leaf = sim.epoch(carol).leaf;
    sim.input(alice, Input::Remove(leaf));

    sim.reload_from(carol, &saved);
    sim.advance(30_000);

    assert!(!sim.is_in(carol));
    assert_eq!(sim.names(bob), ["alice", "bob"]);
    sim.admit(alice, "carol");
    sim.assert_one_epoch(&[alice, bob, carol]);
}

fn is_welcome(message: &LobbyMessage) -> bool {
    matches!(message, LobbyMessage::Welcome { .. })
}

fn is_group_info(message: &LobbyMessage) -> bool {
    matches!(message, LobbyMessage::GroupInfo { .. })
}

/// How many messages `index` got since `from`, and how many of them were
/// lobby messages of this kind.
fn got(sim: &Sim, index: usize, from: usize, kind: fn(&LobbyMessage) -> bool) -> (usize, usize) {
    let link = sim.clients[index].room.link();
    let got = &sim.clients[index].got[from..];
    let of_kind = got.iter().filter(|data| {
        let opened = blindrtc_core::lobby::open(link, &data[1..]);
        opened.is_ok_and(|message| kind(&message))
    });
    (got.len(), of_kind.count())
}

#[test]
fn what_a_newcomer_needs_goes_to_it_alone() {
    let (mut sim, alice, bob, _) = room_of_three();
    let before = sim.clients[bob].got.len();

    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");

    assert_eq!(got(&sim, dave, 0, is_welcome).1, 1);
    // The knock, the commit and Dave's `here`.
    assert_eq!(got(&sim, bob, before, is_welcome), (3, 0));
}

#[test]
fn what_a_member_who_comes_back_needs_goes_to_it_alone() {
    let (mut sim, _, bob, carol) = room_of_three();
    let before = (sim.clients[bob].got.len(), sim.clients[carol].got.len());

    sim.reload(carol);

    assert_eq!(got(&sim, carol, before.1, is_group_info).1, 1);
    // The knock, the rejoin and Carol's `here`.
    assert_eq!(got(&sim, bob, before.0, is_group_info), (3, 0));
}

/// Whoever admits Dave is slow to send the Welcome, and Carol rejoins in the
/// meantime. Dave needs her commit too, or he stays an epoch behind for good.
#[test]
fn a_newcomer_follows_a_rejoin_ordered_before_its_welcome() {
    let (mut sim, alice, _, carol) = room_of_three();
    let dave = sim.knock(alice, "dave");
    sim.clients[dave].frozen = true;
    let missed = sim.log.len();
    sim.admit(alice, "dave");
    sim.reload(carol);
    sim.clients[dave].frozen = false;

    let link = sim.clients[alice].room.link().clone();
    let of_welcome = |(_, data): &(PeerId, Vec<u8>)| {
        blindrtc_core::lobby::open(&link, &data[1..]).is_ok_and(|message| is_welcome(&message))
    };
    let (welcome, others): (Vec<_>, Vec<_>) =
        sim.log[missed..].iter().cloned().partition(of_welcome);
    for message in others.into_iter().chain(welcome) {
        sim.hand(dave, message);
    }

    assert_eq!(sim.epoch(dave).safety_code, sim.epoch(alice).safety_code);
}

#[test]
fn a_member_whose_here_was_lost_is_asked_for_it_and_stays() {
    let (mut sim, alice, bob, carol) = room_of_three();
    sim.unread = Some((alice, carol));
    sim.reload(carol);
    sim.unread = None;
    let before = (sim.clients[alice].got.len(), sim.clients[bob].got.len());

    sim.advance(70_000);

    assert_eq!(sim.ended(carol), None);
    assert_eq!(sim.members(alice).len(), 3);
    // The question goes to everyone, Carol's `here` to Alice alone.
    assert_eq!(sim.clients[alice].got.len() - before.0, 2);
    assert_eq!(sim.clients[bob].got.len() - before.1, 1);
}

#[test]
fn nobody_keeps_asking_for_someone_who_is_gone() {
    let (mut sim, alice, bob, carol) = room_of_three();
    sim.unread = Some((bob, carol));
    sim.reload(carol);
    sim.disconnect(carol);
    // No admin is left to remove her.
    sim.disconnect(alice);
    let before = sim.log.len();

    sim.advance(300_000);

    assert_eq!(sim.log.len() - before, 4);
    assert_eq!(sim.members(bob).len(), 3);
}
