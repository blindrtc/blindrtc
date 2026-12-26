//! SPEC.md §4.2: the name a credential holds.

use crate::wire::MAX_NAME_BYTES;
use openmls::prelude::{BasicCredential, Credential};

/// None if it breaks the rules, which are there because whoever decides on a
/// stranger sees this name.
pub(crate) fn of(credential: &Credential) -> Option<String> {
    let basic = BasicCredential::try_from(credential.clone()).ok()?;
    let name = std::str::from_utf8(basic.identity()).ok()?;
    let holds =
        name.len() <= MAX_NAME_BYTES && !name.trim().is_empty() && !name.chars().any(is_forbidden);
    holds.then(|| name.to_owned())
}

/// `given` as a name that holds to the rules.
pub(crate) fn from(given: &str) -> String {
    let allowed: String = given.chars().filter(|&char| !is_forbidden(char)).collect();
    let allowed = allowed.trim();
    let name = allowed[..allowed.floor_char_boundary(MAX_NAME_BYTES)].trim_end();
    if name.is_empty() { "guest" } else { name }.to_owned()
}

/// Control characters, and those that change the direction of the text around
/// them ([Unicode UAX #9] §2): a name could pass for another, or for more than
/// a name.
fn is_forbidden(char: char) -> bool {
    char.is_control()
        || matches!(char, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
