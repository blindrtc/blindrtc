//! STUN ([RFC 8489]) as far as WebRTC asks for it: a Binding request answered
//! with the address it came from. It shares the SFU's UDP port.

use std::net::{IpAddr, SocketAddr};

const HEADER: usize = 20;
const MAGIC: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const BINDING_REQUEST: [u8; 2] = [0x00, 0x01];
const BINDING_SUCCESS: [u8; 2] = [0x01, 0x01];
const XOR_MAPPED_ADDRESS: [u8; 2] = [0x00, 0x20];

/// The answer to a plain Binding request. Anything else is not for us: a
/// request with an attribute its receiver must understand, such as USERNAME,
/// is a connection check for the SFU.
pub fn answer(datagram: &[u8], source: SocketAddr) -> Option<Vec<u8>> {
    let (header, attributes) = datagram.split_at_checked(HEADER)?;
    let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if header[..2] != BINDING_REQUEST
        || length != attributes.len()
        || header[4..8] != MAGIC
        || requires_more(attributes)
    {
        return None;
    }

    let mask = &header[4..];
    let xor = |bytes: &[u8]| -> Vec<u8> { bytes.iter().zip(mask).map(|(a, b)| a ^ b).collect() };
    let (family, ip) = match source.ip().to_canonical() {
        IpAddr::V4(ip) => (1, xor(&ip.octets())),
        IpAddr::V6(ip) => (2, xor(&ip.octets())),
    };
    let mut value = vec![0, family];
    value.extend(xor(&source.port().to_be_bytes()));
    value.extend(ip);

    let mut out = BINDING_SUCCESS.to_vec();
    out.extend((4 + value.len() as u16).to_be_bytes());
    out.extend(&header[4..]);
    out.extend(XOR_MAPPED_ADDRESS);
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
    Some(out)
}

/// Whether there is an attribute below 0x8000, which RFC 8489 §14 says a
/// receiver must understand, or attributes that cannot be read.
fn requires_more(mut attributes: &[u8]) -> bool {
    while let [kind, _, high, low, rest @ ..] = attributes {
        let padded = usize::from(u16::from_be_bytes([*high, *low])).next_multiple_of(4);
        match rest.split_at_checked(padded) {
            Some((_, next)) if *kind >= 0x80 => attributes = next,
            _ => return true,
        }
    }
    !attributes.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The transaction id of the examples in RFC 5769.
    const TRANSACTION: [u8; 12] = [
        0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
    ];

    fn request(attributes: &[u8]) -> Vec<u8> {
        let length = (attributes.len() as u16).to_be_bytes();
        [
            &BINDING_REQUEST[..],
            &length,
            &MAGIC,
            &TRANSACTION[..],
            attributes,
        ]
        .concat()
    }

    #[test]
    fn a_plain_request_is_answered_with_its_address_as_rfc_5769_encodes_it() {
        let v4 = answer(&request(&[]), "192.0.2.1:32853".parse().unwrap()).unwrap();
        assert_eq!(v4[..4], [0x01, 0x01, 0x00, 0x0c]);
        assert_eq!(v4[8..20], TRANSACTION);
        assert_eq!(
            v4[20..],
            [
                0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43
            ]
        );
        let v6 = "[2001:db8:1234:5678:11:2233:4455:6677]:32853";
        let v6 = answer(&request(&[]), v6.parse().unwrap()).unwrap();
        assert_eq!(
            v6[20..],
            [
                0x00, 0x20, 0x00, 0x14, 0x00, 0x02, 0xa1, 0x47, 0x01, 0x13, 0xa9, 0xfa, 0xa5, 0xd3,
                0xf1, 0x79, 0xbc, 0x25, 0xf4, 0xb5, 0xbe, 0xd2, 0xb9, 0xd9
            ]
        );
    }

    #[test]
    fn only_plain_requests_are_answered() {
        let source = "192.0.2.1:32853".parse().unwrap();
        let software = [0x80, 0x22, 0x00, 0x03, b'a', b'b', b'c', 0x00];
        assert!(answer(&request(&software), source).is_some());
        let username = [0x00, 0x06, 0x00, 0x03, b'a', b':', b'b', 0x00];
        assert_eq!(answer(&request(&username), source), None, "the SFU's");
        assert_eq!(answer(&request(&[0x80, 0x22, 0xff, 0xff]), source), None);
        assert_eq!(answer(&request(&[])[..19], source), None);
        let answered = answer(&request(&[]), source).unwrap();
        assert_eq!(answer(&answered, source), None, "no loop between servers");
    }
}
