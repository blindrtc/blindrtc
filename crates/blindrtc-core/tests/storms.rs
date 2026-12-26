//! SPEC.md §4.5 to §4.7 under random timing: people join, lose the connection
//! and reload while messages are on their way. Whatever happened, everyone
//! ends up in one epoch, as long as someone was in the group all along.
//!
//! `STORMS=5000 cargo test --release --test storms` runs more of them.

mod common;

use blindrtc_core::link::Mode;
use blindrtc_core::room::Input;
use common::sim::Sim;

const NAMES: [&str; 6] = ["alice", "bob", "carol", "dave", "erin", "frank"];
const STEPS: usize = 40;

/// Two admins, and four more who come in during the storm.
fn storm(seed: u64) -> Result<(), String> {
    let mut sim = Sim::default();
    let alice = sim.open_room(NAMES[0], Mode::SFU);
    let bob = sim.knock(alice, NAMES[1]);
    sim.admit(alice, NAMES[1]);
    let leaf = sim.epoch(bob).leaf;
    sim.input(alice, Input::SetAdmin { leaf, admin: true });
    sim.shuffled = Some(seed);

    for _ in 0..STEPS {
        let who = sim.random(sim.clients.len());
        match sim.random(5) {
            0 if sim.clients.len() < NAMES.len() => {
                let link = sim.clients[alice].room.link().clone();
                let name = NAMES[sim.clients.len()];
                sim.add_only(blindrtc_core::room::Room::join(link, name));
            }
            1 | 2
                if (0..sim.clients.len())
                    .any(|other| other != who && sim.holds_the_group(other)) =>
            {
                let reloads = sim.random(2) == 0;
                sim.forgetful = sim.random(3) == 0;
                sim.come_back(who, reloads);
            }
            3 => admit_everyone(&mut sim, &[alice, bob]),
            _ => {
                let ms = sim.random(4000) as u64;
                sim.advance_some(ms);
            }
        }
        let delivered = sim.random(30);
        sim.run_some(delivered);
    }

    // Shorter than what gets a member who is gone removed.
    for _ in 0..25 {
        admit_everyone(&mut sim, &[alice, bob]);
        sim.advance(2000);
    }
    let people = sim.clients.len();
    let state = |index: usize| {
        sim.is_in(index).then(|| {
            let epoch = sim.epoch(index);
            (epoch.number, epoch.members.len(), &epoch.safety_code)
        })
    };
    let first = state(0);
    let one_epoch = (0..people).all(|index| state(index) == first);
    if one_epoch && first.is_some_and(|(_, members, _)| members == people) {
        return Ok(());
    }
    let states: Vec<_> = (0..people)
        .map(|index| format!("  {}: {:?}", NAMES[index], state(index)))
        .collect();
    Err(format!("seed {seed}:\n{}", states.join("\n")))
}

fn admit_everyone(sim: &mut Sim, admins: &[usize]) {
    for &admin in admins {
        for (applicant, _) in sim.knocks(admin) {
            sim.input_only(admin, Input::Admit(applicant));
        }
    }
}

#[test]
fn everyone_ends_in_one_epoch_whatever_the_timing() {
    let storms = std::env::var("STORMS").map_or(5, |count| count.parse().unwrap());
    let failed: Vec<_> = (0..storms).filter_map(|seed| storm(seed).err()).collect();
    assert!(
        failed.is_empty(),
        "{} of {storms} storms\n{}",
        failed.len(),
        failed[..failed.len().min(5)].join("\n")
    );
}
