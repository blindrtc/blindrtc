//! SPEC.md §4.1

use crate::wire::{decode, encode};
use crate::{base64url, from_base64url, random};
use hkdf::Hkdf;
use sha2::Sha256;

pub use blindrtc_wire::{Mode, VERSION};

const LENGTH: usize = 34;

#[derive(Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The link is for a version this client does not support.
    Unsupported(u8),
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub mode: Mode,
    pub secret: [u8; 16],
    pub pin: [u8; 16],
}

impl Link {
    /// A link to a new room of the admin with this fingerprint.
    pub fn new(mode: Mode, admin_fingerprint: &[u8; 32]) -> Self {
        Self {
            mode,
            secret: random(),
            pin: pin_of(admin_fingerprint),
        }
    }

    pub fn parse(token: &str) -> Result<Self, LinkError> {
        let bytes = from_base64url(token).ok_or(LinkError::Invalid)?;
        match bytes.first() {
            Some(&VERSION) => {}
            Some(&other) => return Err(LinkError::Unsupported(other)),
            None => return Err(LinkError::Invalid),
        }
        if bytes.len() != LENGTH {
            return Err(LinkError::Invalid);
        }
        Ok(Self {
            mode: decode(&bytes[1..2]).ok_or(LinkError::Invalid)?,
            secret: bytes[2..18].try_into().unwrap(),
            pin: bytes[18..34].try_into().unwrap(),
        })
    }

    pub fn token(&self) -> String {
        let mut bytes = vec![VERSION];
        bytes.extend(encode(&self.mode));
        bytes.extend(self.secret);
        bytes.extend(self.pin);
        base64url(&bytes)
    }

    pub fn room_id(&self) -> [u8; 16] {
        derive(&self.secret, b"blindrtc v1 room")
    }

    pub fn lobby_key(&self) -> [u8; 32] {
        derive(&self.secret, b"blindrtc v1 lobby")
    }

    pub fn pins(&self, fingerprint: &[u8; 32]) -> bool {
        self.pin == pin_of(fingerprint)
    }
}

fn pin_of(fingerprint: &[u8; 32]) -> [u8; 16] {
    fingerprint[..16].try_into().unwrap()
}

fn derive<const N: usize>(secret: &[u8; 16], info: &[u8]) -> [u8; N] {
    let mut output = [0; N];
    Hkdf::<Sha256>::new(None, secret)
        .expand(info, &mut output)
        .expect("N is far below HKDF's limit");
    output
}
