//! SPEC.md §3.4 and §4.5: which members have a connection, as far as this one
//! knows. Each says so itself, with `here`; the server says when a connection
//! goes.

use super::{ASK_AFTER_MS, REMOVE_AFTER_MS};
use crate::wire::PeerId;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Presence {
    /// The connection each leaf named in its latest `here`.
    here: HashMap<u32, PeerId>,
    absent: HashMap<u32, Absence>,
}

struct Absence {
    since: u64,
    /// When to ask next for a `here` that never came.
    ask_at: Option<u64>,
    /// For so long that an admin removes the member.
    too_long: bool,
}

impl Absence {
    fn new(since: u64) -> Self {
        Self {
            since,
            ask_at: None,
            too_long: false,
        }
    }
}

impl Presence {
    /// A member that never says `here` in this member's hearing is gone, such
    /// as one who was offline when this member joined, or who lost its
    /// connection right after coming back.
    pub(super) fn expect(&mut self, leaves: impl Iterator<Item = u32>, now: u64) {
        for leaf in leaves.filter(|leaf| !self.here.contains_key(leaf)) {
            self.absent.entry(leaf).or_insert(Absence {
                ask_at: Some(now + ASK_AFTER_MS),
                ..Absence::new(now)
            });
        }
    }

    pub(super) fn heard(&mut self, leaf: u32, peer: PeerId, peers: &HashSet<PeerId>, now: u64) {
        if peers.contains(&peer) {
            self.absent.remove(&leaf);
        } else {
            let absence = self.absent.entry(leaf).or_insert(Absence::new(now));
            absence.ask_at = None;
        }
        self.here.insert(leaf, peer);
    }

    /// Whoever has the leaf now is not who had it.
    pub(super) fn forget(&mut self, leaf: u32) {
        self.here.remove(&leaf);
        self.absent.remove(&leaf);
    }

    /// `peers` are the connections in the room now.
    pub(super) fn update(&mut self, peers: &HashSet<PeerId>, now: u64) {
        for (leaf, peer) in &self.here {
            if peers.contains(peer) {
                self.absent.remove(leaf);
            } else {
                self.absent.entry(*leaf).or_insert(Absence::new(now));
            }
        }
    }

    pub(super) fn is_connected(&self, leaf: u32, peers: &HashSet<PeerId>) -> bool {
        self.here
            .get(&leaf)
            .is_some_and(|peer| peers.contains(peer))
    }

    pub(super) fn gone(&self) -> impl Iterator<Item = u32> {
        let gone = self.absent.iter().filter(|(_, absence)| absence.too_long);
        gone.map(|(leaf, _)| *leaf)
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        let waiting = self.absent.values().filter(|absence| !absence.too_long);
        waiting
            .map(|absence| {
                let too_long_at = absence.since + REMOVE_AFTER_MS;
                absence.ask_at.map_or(too_long_at, |at| at.min(too_long_at))
            })
            .min()
    }

    /// The leaves to ask for their `here`. It can be lost: nobody can read one
    /// that comes after two commits. Asks ever less often, until the member
    /// counts as gone.
    pub(super) fn tick(&mut self, now: u64) -> Vec<u32> {
        let mut missing = Vec::new();
        for (leaf, absence) in &mut self.absent {
            let waited = now - absence.since;
            if waited >= REMOVE_AFTER_MS {
                absence.too_long = true;
            } else if absence.ask_at.is_some_and(|at| at <= now) {
                absence.ask_at = Some(now + waited);
                missing.push(*leaf);
            }
        }
        missing.sort_unstable();
        missing
    }
}
