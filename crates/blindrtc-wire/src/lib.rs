//! Every message of SPEC.md as bytes: those between client and server (§4.3,
//! §3.6), in the lobby (§4.4) and in the group (§3.4, §4.4), and the room
//! extension (§4.2). The server needs only this crate, not the cryptography.

mod codec;
mod limits;

pub use codec::{Wire, decode, encode};
use codec::{fields, types};
pub use limits::*;

/// SPEC.md §1.4
pub const VERSION: u8 = 1;

pub type RoomId = [u8; 16];
/// Names one connection to everyone in its room.
pub type PeerId = [u8; 8];
/// Known only to the connection it names.
pub type Token = [u8; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    P2P,
    SFU,
}

types! { Mode:
    0x01 P2P {}
    0x02 SFU {}
}

/// SPEC.md §3.3, in the order of the four sending lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    Camera,
    Screen,
    Mic,
    ScreenAudio,
}

types! { Slot:
    0x00 Camera {}
    0x01 Screen {}
    0x02 Mic {}
    0x03 ScreenAudio {}
}

impl Slot {
    pub const ALL: [Slot; 4] = [Slot::Camera, Slot::Screen, Slot::Mic, Slot::ScreenAudio];

    pub fn is_video(self) -> bool {
        matches!(self, Slot::Camera | Slot::Screen)
    }
}

/// Which slots carry media (SPEC.md §3.4). On the wire one byte, where each
/// slot's number is its bit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    pub camera: bool,
    pub screen: bool,
    pub mic: bool,
    pub screen_audio: bool,
}

impl Wire for Slots {
    fn write(&self, out: &mut Vec<u8>) {
        let slots = [self.camera, self.screen, self.mic, self.screen_audio];
        let bits = slots.iter().enumerate();
        out.push(bits.fold(0, |byte, (bit, on)| byte | u8::from(*on) << bit));
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        let byte = u8::read(input).filter(|byte| *byte < 0x10)?;
        let [camera, screen, mic, screen_audio] = [0, 1, 2, 3].map(|bit| byte >> bit & 1 == 1);
        Some(Self {
            camera,
            screen,
            mic,
            screen_audio,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub mid: String,
    pub peer: PeerId,
    pub slot: Slot,
}

fields! { Track: mid, peer, slot }

/// A STUN or TURN server. STUN leaves `username` and `credential` empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

fields! { IceServer: urls, username, credential }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientMessage {
    Hello {
        v: u8,
    },
    Create {
        room: RoomId,
        mode: Mode,
        /// Empty if the server asks for none.
        password: String,
    },
    Join {
        room: RoomId,
        mode: Mode,
        replaces: Option<Token>,
        /// The last `seq` heard on the connection it replaces, to go on from.
        after: Option<u64>,
    },
    /// To every connection in the room, or only to the peer `to`.
    Send {
        to: Option<PeerId>,
        data: Vec<u8>,
    },
    SfuOffer {
        sdp: String,
    },
}

types! { ClientMessage:
    0x01 Hello { v }
    0x02 Create { room, mode, password }
    0x03 Join { room, mode, replaces, after }
    0x04 Send { to, data }
    0x05 SfuOffer { sdp }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerMessage {
    Ready {
        ice_servers: Vec<IceServer>,
    },
    Entered {
        peer: PeerId,
        token: Token,
        peers: Vec<PeerId>,
        /// The connection goes on as the one it replaces: that many messages
        /// follow, the ones it missed.
        missed: Option<u64>,
    },
    Arrived {
        peer: PeerId,
    },
    Departed {
        peer: PeerId,
    },
    Message {
        seq: u64,
        from: PeerId,
        data: Vec<u8>,
    },
    SfuAnswer {
        sdp: String,
        tracks: Vec<Track>,
    },
    /// How many receiving lines of each kind the member needs (SPEC.md §3.6).
    SfuRenegotiate {
        video: u16,
        audio: u16,
    },
    Error {
        code: ErrorCode,
    },
    /// Nothing but a sign of life.
    Alive,
}

types! { ServerMessage:
    0x81 Ready { ice_servers }
    0x82 Entered { peer, token, peers, missed }
    0x83 Arrived { peer }
    0x84 Departed { peer }
    0x85 Message { seq, from, data }
    0x86 SfuAnswer { sdp, tracks }
    0x87 SfuRenegotiate { video, audio }
    0x88 Error { code }
    0x89 Alive {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    Unsupported,
    Exists,
    NoRoom,
    Mismatch,
    Full,
    Order,
    Denied,
}

types! { ErrorCode:
    0x01 Unsupported {}
    0x02 Exists {}
    0x03 NoRoom {}
    0x04 Mismatch {}
    0x05 Full {}
    0x06 Order {}
    0x07 Denied {}
}

/// The tag byte that starts `data`.
pub const LOBBY: u8 = 0x01;
pub const MLS: u8 = 0x02;

/// `key_package`, `welcome` and `commit` hold whole MLSMessages (RFC 9420 §6),
/// so each says what it is. `group_info` holds one sealed to the init key of
/// the KeyPackage that `to` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LobbyMessage {
    Knock { key_package: Vec<u8> },
    Welcome { to: Vec<u8>, welcome: Vec<u8> },
    GroupInfo { to: Vec<u8>, group_info: Vec<u8> },
    Rejoin { commit: Vec<u8> },
}

types! { LobbyMessage:
    0x01 Knock { key_package }
    0x02 Welcome { to, welcome }
    0x03 GroupInfo { to, group_info }
    0x04 Rejoin { commit }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupMessage {
    /// The sender's connection, and which of its slots carry media. `missing`
    /// asks the members at these leaves for theirs, which never reached it.
    Here {
        peer: PeerId,
        slots: Slots,
        missing: Vec<u32>,
    },
    /// P2P negotiation with leaf `to` (SPEC.md §3.4).
    Offer {
        to: u32,
        sdp: String,
    },
    Answer {
        to: u32,
        sdp: String,
    },
    Ice {
        to: u32,
        candidates: Vec<IceCandidate>,
    },
    Leaving,
    Chat {
        id: [u8; 8],
        text: String,
    },
    /// The application's own: only it knows what `data` holds.
    App {
        kind: String,
        data: Vec<u8>,
    },
}

types! { GroupMessage:
    0x01 Here { peer, slots, missing }
    0x02 Offer { to, sdp }
    0x03 Answer { to, sdp }
    0x04 Ice { to, candidates }
    0x05 Leaving {}
    0x06 Chat { id, text }
    0x07 App { kind, data }
}

/// The fields of WebRTC's `RTCIceCandidateInit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IceCandidate {
    pub candidate: String,
    pub mid: Option<String>,
    pub line: Option<u16>,
    pub ufrag: Option<String>,
}

fields! { IceCandidate: candidate, mid, line, ufrag }

/// SPEC.md §4.2, in the MLS group's context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomExtension {
    pub v: u8,
    pub mode: Mode,
    /// Fingerprints.
    pub admins: Vec<[u8; 32]>,
    pub grants: Vec<Grant>,
}

fields! { RoomExtension: v, mode, admins, grants }

/// SPEC.md §4.6: the owner of `granter_key` made `admin` one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub granter_key: Vec<u8>,
    pub admin: [u8; 32],
    pub signature: Vec<u8>,
}

fields! { Grant: granter_key, admin, signature }
