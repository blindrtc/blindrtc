//! How large each message may be (SPEC.md §4.4). Whoever can see it checks it:
//! the server what it hands on, and members what is inside.

use crate::codec::Wire;

/// Any message to the server.
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// A group message, encrypted.
pub const MAX_SEALED_BYTES: usize = 72 << 10;
/// A group message, decrypted.
pub const MAX_GROUP_MESSAGE_BYTES: usize = 64 << 10;
pub const MAX_CHAT_CHARS: usize = 4000;
/// The password that opening a room can take.
pub const MAX_PASSWORD_BYTES: usize = 1024;
pub const MAX_NAME_BYTES: usize = 64;
/// The KeyPackage in a knock.
pub const MAX_KEY_PACKAGE_BYTES: usize = 16 << 10;
pub const MAX_GRANTS: usize = 32;

/// `ContentType` of [RFC 9420] §6.
const COMMIT: u8 = 3;

/// Whether the server refuses to hand on this `data`: a group message over its
/// limit. Only commits, which grow with the room, may be longer.
pub fn is_too_large(data: &[u8]) -> bool {
    data.len() > MAX_SEALED_BYTES
        && data.split_first().is_some_and(|(&tag, message)| {
            tag == crate::MLS && content_type(message) != Some(COMMIT)
        })
}

/// From the start of a PrivateMessage, which is not encrypted ([RFC 9420]
/// §6.3): version, wire format, group id, epoch and content type.
fn content_type(mut message: &[u8]) -> Option<u8> {
    let input = &mut message;
    <[u8; 4]>::read(input)?;
    Vec::<u8>::read(input)?;
    u64::read(input)?;
    u8::read(input)
}
