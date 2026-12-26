//! SPEC.md §3.4 to §3.6: what the media layer decides. The host feeds it
//! epochs and media messages; the SDK carries out its commands with the
//! browser's WebRTC.

use blindrtc_wire::{GroupMessage, IceCandidate, Mode, PeerId, Slot, Slots, Track};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A media message for the whole group.
    Send(GroupMessage),
    /// The member at the connection `peer` is new, or asks: the host answers it
    /// alone with this member's own `here`.
    Greet {
        peer: PeerId,
    },
    /// For the frame transforms (SPEC.md §3.2).
    Keys {
        epoch: u64,
        base_key: [u8; 32],
        leaf: u32,
    },
    /// P2P: connect to `leaf`, offering if `offer` (SPEC.md §3.5).
    Open {
        leaf: u32,
        offer: bool,
    },
    Close {
        leaf: u32,
    },
    /// P2P negotiation that `from` sent this member.
    Signal {
        from: u32,
        signal: Signal,
    },
    Slots {
        leaf: u32,
        slots: Slots,
    },
    /// `leaf` left the group; whatever it sent is gone.
    Left {
        leaf: u32,
    },
    /// SFU: every receiving line that carries a member's stream, by mid. Sent
    /// whole whenever it changes.
    Tracks(Vec<RemoteTrack>),
    /// SFU: open a new connection to it and offer, closing any old one.
    OpenSfu,
    /// From the SFU, for the browser's connection to it (SPEC.md §3.6).
    SfuAnswer {
        sdp: String,
    },
    SfuRenegotiate {
        video: u16,
        audio: u16,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    Offer(String),
    Answer(String),
    Ice(Vec<IceCandidate>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemoteTrack {
    pub mid: String,
    pub leaf: u32,
    pub slot: Slot,
}

pub struct Media {
    mode: Mode,
    leaf: Option<u32>,
    members: BTreeSet<u32>,
    peers: BTreeSet<u32>,
    /// Members added since this one entered, until their first `here`.
    newcomers: BTreeSet<u32>,
    /// Whose signals are for a connection that both ends closed since.
    stale: BTreeSet<u32>,
    here: HashMap<u32, PeerId>,
    tracks: Vec<Track>,
    shown: Vec<RemoteTrack>,
}

impl Media {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            leaf: None,
            members: BTreeSet::new(),
            peers: BTreeSet::new(),
            newcomers: BTreeSet::new(),
            stale: BTreeSet::new(),
            here: HashMap::new(),
            tracks: Vec::new(),
            shown: Vec::new(),
        }
    }

    /// Every epoch: the members' leaves, and the leaves its commit removed,
    /// which may hold someone new now.
    pub fn epoch(
        &mut self,
        number: u64,
        base_key: [u8; 32],
        leaf: u32,
        members: &[u32],
        removed: &[u32],
    ) -> Vec<Command> {
        let mut out = vec![Command::Keys {
            epoch: number,
            base_key,
            leaf,
        }];
        let first = self.leaf.is_none();
        self.leaf = Some(leaf);
        let members: BTreeSet<u32> = members.iter().copied().filter(|&m| m != leaf).collect();
        let gone: Vec<u32> = self
            .members
            .iter()
            .copied()
            .filter(|m| removed.contains(m) || !members.contains(m))
            .collect();
        for leaf in gone {
            self.here.remove(&leaf);
            self.newcomers.remove(&leaf);
            self.stale.remove(&leaf);
            self.members.remove(&leaf);
            if self.peers.remove(&leaf) {
                out.push(Command::Close { leaf });
            }
            out.push(Command::Left { leaf });
        }
        if !first {
            self.newcomers.extend(members.difference(&self.members));
        }
        self.members = members;
        if self.mode == Mode::P2P {
            for &other in &self.members {
                if self.peers.insert(other) {
                    out.push(Command::Open {
                        leaf: other,
                        offer: leaf < other,
                    });
                }
            }
        }
        if first && self.mode == Mode::SFU {
            out.push(Command::OpenSfu);
        }
        self.show_tracks(&mut out);
        out
    }

    /// This member lost its connection and goes on in the group. The others
    /// open theirs to it again when they hear so. Until `caught_up`, their
    /// signals are from before that.
    pub fn reopen(&mut self) -> Vec<Command> {
        if self.mode == Mode::SFU {
            self.tracks.clear();
            self.shown.clear();
            return vec![Command::OpenSfu];
        }
        self.stale = self.peers.clone();
        let peers = self.peers.clone();
        peers.into_iter().flat_map(|leaf| self.open(leaf)).collect()
    }

    pub fn caught_up(&mut self) {
        self.stale.clear();
    }

    /// The connection `peer` goes on after a drop.
    pub fn returned(&mut self, peer: PeerId) -> Vec<Command> {
        let known = self.here.iter().find(|(_, known)| **known == peer);
        match known {
            Some((&leaf, _)) if self.peers.contains(&leaf) => self.open(leaf).into(),
            _ => Vec::new(),
        }
    }

    fn open(&self, leaf: u32) -> [Command; 2] {
        let offer = self.leaf.is_some_and(|own| own < leaf);
        [Command::Close { leaf }, Command::Open { leaf, offer }]
    }

    /// The host lost the group, to reconnect or for good: every connection
    /// closes and every member is gone.
    pub fn reset(&mut self) -> Vec<Command> {
        let mut out: Vec<Command> = self
            .peers
            .iter()
            .map(|&leaf| Command::Close { leaf })
            .collect();
        out.extend(self.members.iter().map(|&leaf| Command::Left { leaf }));
        *self = Self::new(self.mode);
        out
    }

    /// P2P negotiation from the browser, for `to`.
    pub fn signal(&mut self, to: u32, signal: Signal) -> Vec<Command> {
        if !self.peers.contains(&to) {
            return Vec::new();
        }
        let message = match signal {
            Signal::Offer(sdp) => GroupMessage::Offer { to, sdp },
            Signal::Answer(sdp) => GroupMessage::Answer { to, sdp },
            Signal::Ice(candidates) => GroupMessage::Ice { to, candidates },
        };
        vec![Command::Send(message)]
    }

    /// A media message from the member at `from`.
    pub fn message(&mut self, from: u32, message: GroupMessage) -> Vec<Command> {
        let mut out = Vec::new();
        if !self.members.contains(&from) {
            return out;
        }
        let is_signal = matches!(
            message,
            GroupMessage::Offer { .. } | GroupMessage::Answer { .. } | GroupMessage::Ice { .. }
        );
        if is_signal && self.stale.contains(&from) {
            return out;
        }
        let me = self.leaf;
        let signal =
            |to: u32, signal: Signal| (Some(to) == me).then_some(Command::Signal { from, signal });
        match message {
            GroupMessage::Here {
                peer,
                slots,
                missing,
            } => {
                let asked = me.is_some_and(|me| missing.contains(&me));
                if self.newcomers.remove(&from) || asked {
                    out.push(Command::Greet { peer });
                }
                self.here.insert(from, peer);
                out.push(Command::Slots { leaf: from, slots });
                self.show_tracks(&mut out);
            }
            GroupMessage::Offer { to, sdp } if self.peers.contains(&from) => {
                out.extend(signal(to, Signal::Offer(sdp)));
            }
            GroupMessage::Answer { to, sdp } if self.peers.contains(&from) => {
                out.extend(signal(to, Signal::Answer(sdp)));
            }
            GroupMessage::Ice { to, candidates } if self.peers.contains(&from) => {
                out.extend(signal(to, Signal::Ice(candidates)));
            }
            _ => {}
        }
        out
    }

    /// SFU: the `tracks` of an `sfu_answer` (SPEC.md §3.6).
    pub fn sfu_tracks(&mut self, tracks: Vec<Track>) -> Vec<Command> {
        let mut out = Vec::new();
        self.tracks = tracks;
        self.show_tracks(&mut out);
        out
    }

    /// Maps each track's `peer` to a member through `here`. A track whose
    /// peer no member named is left out until one does.
    fn show_tracks(&mut self, out: &mut Vec<Command>) {
        let leaf_of: HashMap<PeerId, u32> = self
            .here
            .iter()
            .map(|(&leaf, peer)| (*peer, leaf))
            .collect();
        let mut tracks: Vec<RemoteTrack> = self
            .tracks
            .iter()
            .filter_map(|track| {
                Some(RemoteTrack {
                    mid: track.mid.clone(),
                    leaf: *leaf_of.get(&track.peer)?,
                    slot: track.slot,
                })
            })
            .collect();
        tracks.sort();
        if tracks != self.shown {
            self.shown = tracks.clone();
            out.push(Command::Tracks(tracks));
        }
    }
}
