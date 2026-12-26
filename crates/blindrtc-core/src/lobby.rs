//! SPEC.md §4.4, lobby messages.

use crate::link::Link;
use crate::wire::{decode, encode};
use crate::{CIPHERSUITE, random};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use openmls::prelude::group_info::VerifiableGroupInfo;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_traits::types::HpkeCiphertext;

pub use crate::wire::LobbyMessage;

const NONCE_LENGTH: usize = 12;
/// Keeps a sealed GroupInfo apart from what MLS seals to the same init key.
const GROUP_INFO_LABEL: &[u8] = b"blindrtc 1 group_info";

#[derive(Debug, PartialEq, Eq)]
pub enum LobbyError {
    /// Wrong room, or changed on the way.
    Unreadable,
    Malformed,
    NotAKeyPackage,
    InvalidKeyPackage,
}

pub fn knock(key_package: &KeyPackage) -> LobbyMessage {
    let message = MlsMessageOut::from(key_package.clone());
    LobbyMessage::Knock {
        key_package: message
            .tls_serialize_detached()
            .expect("a KeyPackage serializes"),
    }
}

pub fn welcome(
    key_package: &KeyPackage,
    welcome: &MlsMessageOut,
    crypto: &impl OpenMlsCrypto,
) -> LobbyMessage {
    LobbyMessage::Welcome {
        to: applicant_id(key_package, crypto),
        welcome: welcome
            .tls_serialize_detached()
            .expect("a Welcome serializes"),
    }
}

/// The length of an ML-DSA-44 signature, with its own length before it.
const SIGNATURE_LENGTH: usize = 2 + 2420;

/// Only the holder of the KeyPackage can open it: a GroupInfo names every
/// member, which the link alone must not reveal (SPEC.md §2.2).
pub fn seal_group_info(
    key_package: &KeyPackage,
    group_info: &MlsMessageOut,
    crypto: &impl OpenMlsCrypto,
) -> LobbyMessage {
    let to = applicant_id(key_package, crypto);
    let group_info = group_info
        .tls_serialize_detached()
        .expect("a GroupInfo serializes");
    let sealed = crypto
        .hpke_seal(
            CIPHERSUITE.hpke_config(),
            key_package.hpke_init_key().as_slice(),
            GROUP_INFO_LABEL,
            &to,
            &group_info,
        )
        .expect("a valid KeyPackage's init key seals");
    LobbyMessage::GroupInfo {
        to,
        group_info: sealed
            .tls_serialize_detached()
            .expect("an HPKE ciphertext serializes"),
    }
}

/// The GroupInfo and who signed it. openmls does not tell the signer, whose
/// leaf index is the last field before the signature ([RFC 9420] §12.4.3).
pub fn open_group_info(
    bundle: &KeyPackageBundle,
    sealed: &[u8],
    crypto: &impl OpenMlsCrypto,
) -> Option<(VerifiableGroupInfo, LeafNodeIndex)> {
    let sealed = HpkeCiphertext::tls_deserialize_exact(sealed).ok()?;
    let opened = crypto
        .hpke_open(
            CIPHERSUITE.hpke_config(),
            &sealed,
            bundle.init_private_key(),
            GROUP_INFO_LABEL,
            &applicant_id(bundle.key_package(), crypto),
        )
        .ok()?;
    let signed = opened.len().checked_sub(SIGNATURE_LENGTH)?;
    let signer = u32::from_be_bytes(*opened[..signed].last_chunk()?);
    match MlsMessageIn::tls_deserialize_exact(opened).ok()?.extract() {
        MlsMessageBodyIn::GroupInfo(group_info) => Some((group_info, LeafNodeIndex::new(signer))),
        _ => None,
    }
}

/// The applicant id: the KeyPackage's reference ([RFC 9420] §5.2).
pub fn applicant_id(key_package: &KeyPackage, crypto: &impl OpenMlsCrypto) -> Vec<u8> {
    key_package
        .hash_ref(crypto)
        .expect("the ciphersuite's hash works")
        .as_slice()
        .to_vec()
}

/// Reads the KeyPackage of a knock and checks its signature.
pub fn read_key_package(
    bytes: &[u8],
    crypto: &impl OpenMlsCrypto,
) -> Result<KeyPackage, LobbyError> {
    let message = MlsMessageIn::tls_deserialize_exact(bytes).map_err(|_| LobbyError::Malformed)?;
    let MlsMessageBodyIn::KeyPackage(key_package) = message.extract() else {
        return Err(LobbyError::NotAKeyPackage);
    };
    key_package
        .validate(crypto, ProtocolVersion::Mls10)
        .map_err(|_| LobbyError::InvalidKeyPackage)
}

pub fn seal(link: &Link, message: &LobbyMessage) -> Vec<u8> {
    seal_with_nonce(link, random(), &encode(message))
}

pub fn open(link: &Link, sealed: &[u8]) -> Result<LobbyMessage, LobbyError> {
    if sealed.len() < NONCE_LENGTH {
        return Err(LobbyError::Unreadable);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LENGTH);
    let room_id = link.room_id();
    let plaintext = cipher(link)
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: &room_id,
            },
        )
        .map_err(|_| LobbyError::Unreadable)?;
    decode(&plaintext).ok_or(LobbyError::Malformed)
}

fn seal_with_nonce(link: &Link, nonce: [u8; NONCE_LENGTH], plaintext: &[u8]) -> Vec<u8> {
    let room_id = link.room_id();
    let ciphertext = cipher(link)
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: &room_id,
            },
        )
        .expect("ChaCha20-Poly1305 seals any message this size");
    [nonce.as_slice(), &ciphertext].concat()
}

fn cipher(link: &Link) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(Key::from_slice(&link.lobby_key()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64url;

    /// SPEC.md Appendix B.6
    #[test]
    fn sealing_matches_the_spec_example() {
        let link = Link::parse("AQH_S1UnZQ52QmwPal57wNiDuIa8BKZImmWF_fJcVdgdcQ").unwrap();
        let plaintext = [0x01, 0x04, 0x00, 0x01, 0x00, 0x05];
        let nonce = std::array::from_fn(|i| i as u8);
        let sealed = seal_with_nonce(&link, nonce, &plaintext);

        assert_eq!(
            base64url(&link.lobby_key()),
            "Z8p9hoAObdLJBuHUY8k5OHpEURl2waex2x-ufXFzGvc"
        );
        assert_eq!(
            base64url(&sealed),
            "AAECAwQFBgcICQoLSfyO5f0uaMwkQ0qKlq8jiokC24forw"
        );
        assert_eq!(
            open(&link, &sealed),
            Ok(LobbyMessage::Knock {
                key_package: vec![0, 1, 0, 5]
            })
        );
    }
}
