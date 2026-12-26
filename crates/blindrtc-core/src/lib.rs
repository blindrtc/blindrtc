mod extension;
pub mod link;
pub mod lobby;
pub mod media;
mod name;
pub mod room;
mod rules;
pub use blindrtc_wire as wire;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use openmls::prelude::*;
use sha2::{Digest, Sha256};

/// SPEC.md §4.2
pub const CIPHERSUITE: Ciphersuite =
    Ciphersuite::MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44;

/// The key length of SFrame's `AES_256_GCM_SHA512_128`.
const SFRAME_KEY_LENGTH: usize = 32;

/// RFC 9605 §5.2
const SFRAME_EXPORTER_LABEL: &str = "SFrame 1.0 Base Key";

/// SPEC.md §2.4
pub fn fingerprint(signature_public_key: &[u8]) -> [u8; 32] {
    Sha256::digest(signature_public_key).into()
}

/// SPEC.md §2.4
pub fn show_fingerprint(fingerprint: &[u8; 32]) -> String {
    fingerprint[..16]
        .chunks(2)
        .map(|pair| format!("{:02x}{:02x}", pair[0], pair[1]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// SPEC.md §2.4
pub fn safety_code(group: &MlsGroup) -> String {
    safety_code_of(group.epoch_authenticator().as_slice())
}

/// SPEC.md §2.4
pub fn safety_code_of(epoch_authenticator: &[u8]) -> String {
    epoch_authenticator[..30]
        .chunks(5)
        .map(|bytes| {
            let number = bytes
                .iter()
                .fold(0u64, |number, byte| number << 8 | u64::from(*byte));
            format!("{:05}", number % 100_000)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// RFC 9605 §5.2
pub fn sframe_base_key(
    group: &MlsGroup,
    crypto: &impl OpenMlsCrypto,
) -> Result<[u8; SFRAME_KEY_LENGTH], ExportSecretError> {
    let secret = group.export_secret(crypto, SFRAME_EXPORTER_LABEL, b"", SFRAME_KEY_LENGTH)?;
    Ok(secret
        .try_into()
        .expect("the exporter returns the length it is asked for"))
}

/// SPEC.md: base64url without padding. Padded or non-canonical input is
/// refused, so every value has one spelling.
pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn from_base64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has a source of randomness");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_safety_code_is_six_groups_of_five_digits_each_from_five_bytes() {
        // 0xff_ff_ff_ff_ff = 1_099_511_627_775
        assert_eq!(
            safety_code_of(&[0xff; 48]),
            "27775 27775 27775 27775 27775 27775"
        );
        // SPEC.md Appendix B.6
        let authenticator: [u8; 48] = std::array::from_fn(|index| index as u8);
        assert_eq!(
            safety_code_of(&authenticator),
            "09060 60585 12110 63635 15160 66685"
        );
    }

    #[test]
    fn a_fingerprint_is_shown_as_its_first_sixteen_bytes() {
        let shown = show_fingerprint(&[0xab; 32]);
        assert_eq!(shown, "abab abab abab abab abab abab abab abab");
    }

    #[test]
    fn base64url_has_one_spelling_for_each_value() {
        assert_eq!(base64url(&[0, 1, 0, 5]), "AAEABQ");
        assert_eq!(from_base64url("AAEABQ"), Some(vec![0, 1, 0, 5]));
        assert_eq!(from_base64url("AAEABQ=="), None, "padding");
        assert_eq!(
            from_base64url("AAEABR"),
            None,
            "non-canonical trailing bits"
        );
        assert_eq!(from_base64url("AAEA+Q"), None, "standard alphabet");
    }
}
