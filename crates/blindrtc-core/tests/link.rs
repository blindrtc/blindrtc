use blindrtc_core::link::{Link, LinkError, Mode};
use blindrtc_core::{base64url, from_base64url};

const TOKEN: &str = "AQH_S1UnZQ52QmwPal57wNiDuIa8BKZImmWF_fJcVdgdcQ";
const ADMIN: &str = "uIa8BKZImmWF_fJcVdgdcWBdbNOYgLe9rJsKKKpyEH8";

fn admin() -> [u8; 32] {
    from_base64url(ADMIN).unwrap().try_into().unwrap()
}

#[test]
fn the_spec_example_link_reads_back_to_the_same_values() {
    let link = Link::parse(TOKEN).unwrap();
    assert_eq!(link.mode, Mode::P2P);
    assert!(link.pins(&admin()));
    assert_eq!(base64url(&link.room_id()), "e8GmfHXwL3_iYwktCgIqmA");
    assert_eq!(link.token(), TOKEN);
}

#[test]
fn a_new_link_is_46_characters_and_pins_its_admin() {
    let link = Link::new(Mode::SFU, &admin());
    assert_eq!(link.token().len(), 46);
    assert_eq!(Link::parse(&link.token()), Ok(link.clone()));
    assert!(link.pins(&admin()));
    assert_ne!(Link::new(Mode::SFU, &admin()).secret, link.secret);
}

#[test]
fn a_link_for_another_version_is_unsupported_whatever_its_length() {
    let mut bytes = from_base64url(TOKEN).unwrap();
    bytes[0] = 2;
    assert_eq!(
        Link::parse(&base64url(&bytes)),
        Err(LinkError::Unsupported(2))
    );
    assert_eq!(
        Link::parse(&base64url(&[2, 9])),
        Err(LinkError::Unsupported(2))
    );
}

#[test]
fn a_damaged_link_is_invalid() {
    let mut unknown_mode = from_base64url(TOKEN).unwrap();
    unknown_mode[1] = 3;
    let cases = [
        String::new(),
        TOKEN[..45].to_owned(),
        format!("{TOKEN}A"),
        format!("{TOKEN}=="),
        TOKEN.replace('_', "/"),
        base64url(&unknown_mode),
    ];
    for token in cases {
        assert_eq!(Link::parse(&token), Err(LinkError::Invalid), "{token:?}");
    }
}
