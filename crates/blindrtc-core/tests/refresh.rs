//! SPEC.md §4.6: a group whose keys have not changed for ten minutes changes
//! them, and its members take turns to do it.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::room::Input;
use blindrtc_core::wire::PeerId;
use common::sim::Sim;

const TEN_MINUTES: u64 = 600_000;
const NEXT_IN_TURN: u64 = 10_000;

fn room_of_three() -> (Sim, [usize; 3]) {
    Sim::with(Mode::SFU, ["alice", "bob", "carol"])
}

/// Who sent what the server handed out since `before`.
fn senders_since(sim: &Sim, before: usize) -> Vec<PeerId> {
    sim.log[before..].iter().map(|(from, _)| *from).collect()
}

/// The client whose turn it is while everyone is connected.
fn next_to_refresh(sim: &Sim, people: &[usize]) -> usize {
    people[sim.epoch(people[0]).number as usize % people.len()]
}

#[test]
fn after_ten_quiet_minutes_the_keys_change_for_everyone() {
    let (mut sim, people) = room_of_three();
    let before = sim.epoch(people[0]);
    let (number, base_key) = (before.number, before.sframe_base_key);

    sim.advance(TEN_MINUTES - 1);
    assert_eq!(sim.epoch(people[0]).number, number);

    sim.advance(1);
    let after = sim.epoch(people[0]);
    assert_eq!(after.number, number + 1);
    assert_ne!(after.sframe_base_key, base_key);
    assert_eq!(after.members.len(), 3);
    sim.assert_one_epoch(&people);
}

#[test]
fn the_members_take_turns_to_refresh_the_keys() {
    let (mut sim, people) = room_of_three();
    let mut refreshed = Vec::new();
    for _ in people {
        let before = sim.log.len();
        sim.advance(TEN_MINUTES);
        let senders = senders_since(&sim, before);
        assert_eq!(senders.len(), 1, "one commit and nothing else");
        refreshed.extend(senders);
    }
    refreshed.sort_unstable();
    let mut everyone = people.map(|person| sim.peer(person));
    everyone.sort_unstable();
    assert_eq!(refreshed, everyone);
}

#[test]
fn if_the_one_whose_turn_it_is_does_not_refresh_the_next_one_does() {
    let (mut sim, people) = room_of_three();
    let frozen = next_to_refresh(&sim, &people);
    let others: Vec<_> = people.into_iter().filter(|who| *who != frozen).collect();
    let epoch = sim.epoch(others[0]).number;
    sim.clients[frozen].frozen = true;

    sim.advance(TEN_MINUTES + NEXT_IN_TURN - 1);
    assert_eq!(sim.epoch(others[0]).number, epoch);
    sim.advance(1);
    assert_eq!(sim.epoch(others[0]).number, epoch + 1);
    sim.assert_one_epoch(&others);
}

#[test]
fn a_member_without_a_connection_has_no_turn() {
    let (mut sim, people) = room_of_three();
    let away = next_to_refresh(&sim, &people);
    let others: Vec<_> = people.into_iter().filter(|who| *who != away).collect();
    let epoch = sim.epoch(others[0]).number;

    sim.advance(TEN_MINUTES - 5_000);
    sim.disconnect(away);
    sim.advance(5_000);

    assert_eq!(sim.epoch(others[0]).number, epoch + 1);
    sim.reconnect(away);
    sim.assert_one_epoch(&people);
}

#[test]
fn two_members_who_refresh_at_once_do_not_split_the_room() {
    let (mut sim, people) = room_of_three();
    let [alice, bob, carol] = people;
    let epoch = sim.epoch(alice).number;
    let before = sim.log.len();

    sim.now += TEN_MINUTES + 3 * NEXT_IN_TURN;
    sim.inputs(vec![(alice, Input::Tick), (carol, Input::Tick)]);

    assert_eq!(senders_since(&sim, before).len(), 2);
    assert_eq!(sim.epoch(alice).number, epoch + 1);
    sim.assert_one_epoch(&people);
    sim.input(carol, Input::Chat("still here".into()));
    assert_eq!(sim.chats(bob), ["still here"]);
}

#[test]
fn any_other_commit_starts_the_ten_minutes_again() {
    let (mut sim, [alice, bob, carol]) = room_of_three();
    sim.advance(TEN_MINUTES / 2);
    let dave = sim.knock(alice, "dave");
    sim.admit(alice, "dave");
    let epoch = sim.epoch(alice).number;

    sim.advance(TEN_MINUTES - 1);
    assert_eq!(sim.epoch(alice).number, epoch);
    sim.advance(1);
    assert_eq!(sim.epoch(alice).number, epoch + 1);
    sim.assert_one_epoch(&[alice, bob, carol, dave]);
}
