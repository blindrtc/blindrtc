//! SPEC.md §4.7: a member whose connection drops goes on where it was. It
//! keeps its group, and the server gives it the messages it missed.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::media::session::{Command, Signal};
use blindrtc_core::room::{End, Input};
use common::sim::Sim;

fn say(sim: &mut Sim, index: usize, text: &str) {
    sim.input(index, Input::Chat(text.to_owned()));
}

#[test]
fn a_short_drop_changes_nothing_in_the_group_and_loses_no_message() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let epoch = sim.epoch(alice).number;
    let peer = sim.peer(carol);

    sim.disconnect(carol);
    say(&mut sim, bob, "carol?");
    sim.advance(20_000);
    sim.reconnect(carol);

    assert_eq!(sim.chats(carol), ["carol?"]);
    assert_eq!(sim.peer(carol), peer);
    for person in [alice, bob, carol] {
        assert_eq!(sim.epoch(person).number, epoch);
    }
    say(&mut sim, carol, "back");
    assert_eq!(sim.chats(alice), ["carol?", "back"]);
    sim.advance(120_000);
    sim.disconnect(carol);
    sim.advance(59_999);
    assert_eq!(sim.members(alice).len(), 3, "the minute starts anew");
}

#[test]
fn who_comes_back_follows_the_commits_it_missed() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    sim.disconnect(carol);
    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");
    sim.reload(bob);
    say(&mut sim, dave, "hello");
    let epoch = sim.epoch(alice).number;

    sim.reconnect(carol);

    sim.assert_one_epoch(&[alice, bob, carol, dave]);
    assert_eq!(sim.epoch(carol).number, epoch, "no commit of her own");
    assert_eq!(sim.chats(carol), ["hello"]);
}

#[test]
fn what_was_said_into_a_dead_connection_arrives_once_it_is_back() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    sim.disconnect(carol);
    say(&mut sim, carol, "anyone?");
    // Two commits: nobody could read it as it was encrypted then.
    for name in ["dave", "erin"] {
        sim.knock(alice, name);
        sim.admit(alice, name);
    }
    assert!(sim.chats(bob).is_empty());

    sim.reconnect(carol);

    assert_eq!(sim.chats(alice), ["anyone?"]);
    assert_eq!(sim.chats(bob), ["anyone?"]);
}

#[test]
fn what_reached_the_server_before_the_drop_is_not_said_twice() {
    let (mut sim, [alice, _, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    sim.drop_after_sending = Some((carol, 0x02));
    say(&mut sim, carol, "once");
    sim.reconnect(carol);
    say(&mut sim, carol, "more");
    assert_eq!(sim.chats(alice), ["once", "more"]);
}

#[test]
fn an_admission_cut_off_by_a_drop_goes_through() {
    for reached_the_server in [true, false] {
        let (mut sim, [alice, bob, _]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
        let dave = sim.knock(alice, "dave");
        if reached_the_server {
            sim.drop_after_sending = Some((alice, 0x02));
        } else {
            sim.disconnect(alice);
        }
        sim.admit(alice, "dave");
        assert!(!sim.is_in(dave));

        sim.reconnect(alice);

        assert!(sim.is_in(dave), "reached the server: {reached_the_server}");
        sim.assert_one_epoch(&[alice, bob, dave]);
    }
}

#[test]
fn everyone_drops_at_once_and_the_group_goes_on() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let code = sim.epoch(alice).safety_code.clone();
    for person in [alice, bob, carol] {
        sim.disconnect(person);
    }
    sim.advance(30_000);
    for person in [carol, alice, bob] {
        sim.reconnect(person);
    }
    assert_eq!(sim.epoch(alice).safety_code, code);
    say(&mut sim, bob, "all here");
    assert_eq!(sim.chats(alice), ["all here"]);
    assert_eq!(sim.chats(carol), ["all here"]);
}

#[test]
fn who_cannot_go_on_rejoins() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let epoch = sim.epoch(alice).number;
    sim.disconnect(carol);
    sim.forgetful = true;
    sim.reconnect(carol);
    sim.assert_one_epoch(&[alice, bob, carol]);
    assert_eq!(sim.epoch(alice).number, epoch + 1);
    assert_eq!(sim.members(alice).len(), 3);
}

/// Alice does not hear that Carol came back, and counts a minute without her.
#[test]
fn an_admin_who_was_away_removes_nobody_who_is_there() {
    let (mut sim, [alice, _, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    sim.disconnect(carol);
    sim.advance(10_000);
    sim.disconnect(alice);
    sim.reconnect(carol);
    sim.advance(55_000);

    sim.reconnect(alice);

    assert_eq!(sim.ended(carol), None);
    assert_eq!(sim.members(alice).len(), 3);
}

#[test]
fn who_was_removed_while_away_learns_it() {
    let (mut sim, [alice, _, carol]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
    let leaf = sim.epoch(carol).leaf;
    sim.disconnect(carol);
    sim.input(alice, Input::Remove(leaf));
    sim.reconnect(carol);
    assert_eq!(sim.ended(carol), Some(End::Removed));
}

fn opened(commands: &[Command]) -> Vec<(u32, bool)> {
    commands
        .iter()
        .filter_map(|command| match command {
            Command::Open { leaf, offer } => Some((*leaf, *offer)),
            _ => None,
        })
        .collect()
}

#[test]
fn both_ends_of_a_p2p_connection_open_it_again() {
    let (mut sim, [alice, bob, carol]) = Sim::with(Mode::P2P, ["alice", "bob", "carol"]);
    let offer = |sdp: &str| Signal::Offer(sdp.to_owned());
    sim.disconnect(bob);
    // For a connection that both are about to close.
    sim.input(
        alice,
        Input::Signal {
            to: 1,
            signal: offer("old"),
        },
    );
    for person in [alice, bob, carol] {
        sim.clients[person].media.clear();
    }

    sim.reconnect(bob);

    assert_eq!(opened(&sim.clients[bob].media), [(0, false), (2, true)]);
    assert_eq!(opened(&sim.clients[alice].media), [(1, true)]);
    assert_eq!(opened(&sim.clients[carol].media), [(1, false)]);
    let heard = |sim: &Sim, sdp: &str| {
        sim.clients[bob].media.contains(&Command::Signal {
            from: 0,
            signal: offer(sdp),
        })
    };
    assert!(!heard(&sim, "old"));
    sim.input(
        alice,
        Input::Signal {
            to: 1,
            signal: offer("new"),
        },
    );
    assert!(heard(&sim, "new"));
}

#[test]
fn an_sfu_connection_is_opened_again_after_a_drop() {
    for forgetful in [false, true] {
        let (mut sim, [_, bob, _]) = Sim::with(Mode::SFU, ["alice", "bob", "carol"]);
        let opens = |sim: &Sim| {
            let media = sim.clients[bob].media.iter();
            media.filter(|c| **c == Command::OpenSfu).count()
        };
        assert_eq!(opens(&sim), 1);
        sim.forgetful = forgetful;
        sim.disconnect(bob);
        sim.reconnect(bob);
        assert_eq!(opens(&sim), 2, "the server forgets: {forgetful}");
    }
}

/// A browser does not tell its page that the network under a WebSocket failed.
#[test]
fn a_member_who_hears_nothing_from_the_server_opens_another_connection() {
    let (mut sim, [alice, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    sim.advance(120_000);
    assert_eq!(sim.clients[bob].reconnects, 0, "a quiet room is not silent");

    sim.clients[bob].cut_off = true;
    say(&mut sim, bob, "lost on the way");
    say(&mut sim, alice, "are you there?");
    sim.advance(14_000);
    assert_eq!(sim.clients[bob].reconnects, 0);
    sim.advance(12_000);
    assert_eq!(sim.clients[bob].reconnects, 1);
    assert_eq!(sim.chats(bob), ["are you there?"]);
    assert_eq!(sim.chats(alice), ["lost on the way"]);
    sim.assert_one_epoch(&[alice, bob]);
}

#[test]
fn a_connection_that_does_not_open_is_given_up_too() {
    let (mut sim, [_, bob]) = Sim::with(Mode::SFU, ["alice", "bob"]);
    sim.disconnect(bob);
    sim.advance(76_000);
    assert_eq!(sim.clients[bob].reconnects, 3);
}
