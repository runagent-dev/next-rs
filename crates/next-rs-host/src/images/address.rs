//! Which addresses an image may come from (SEC-7).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The ranges that the package `ipaddr.js` does not call "unicast", as a network and its bits.
const V4: [([u8; 4], u32); 20] = [
    ([0, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([100, 64, 0, 0], 10),
    ([127, 0, 0, 0], 8),
    ([169, 254, 0, 0], 16),
    ([172, 16, 0, 0], 12),
    ([192, 0, 0, 0], 24),
    ([192, 0, 2, 0], 24),
    ([192, 31, 196, 0], 24),
    ([192, 52, 193, 0], 24),
    ([192, 88, 99, 0], 24),
    ([192, 168, 0, 0], 16),
    ([192, 175, 48, 0], 24),
    ([198, 18, 0, 0], 15),
    ([198, 51, 100, 0], 24),
    ([203, 0, 113, 0], 24),
    ([224, 0, 0, 0], 4),
    ([240, 0, 0, 0], 4),
    ([255, 255, 255, 255], 32),
    // Azure answers questions about the machine here. Next.js does not know this one.
    ([168, 63, 129, 16], 32),
];

const V6: [([u16; 8], u32); 23] = [
    ([0x64, 0xff9b, 0, 0, 0, 0, 0, 0], 96),
    ([0x100, 0, 0, 0, 0, 0, 0, 0], 64),
    ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23),
    ([0x2001, 0, 0, 0, 0, 0, 0, 0], 32),
    ([0x2001, 2, 0, 0, 0, 0, 0, 0], 48),
    ([0x2001, 3, 0, 0, 0, 0, 0, 0], 32),
    ([0x2001, 4, 0x112, 0, 0, 0, 0, 0], 48),
    ([0x2001, 0x10, 0, 0, 0, 0, 0, 0], 28),
    ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),
    ([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28),
    ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32),
    ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
    ([0x2620, 0x4f, 0x8000, 0, 0, 0, 0, 0], 48),
    ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),
    ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),
    ([0xff00, 0, 0, 0, 0, 0, 0, 0], 8),
    // An IPv4 address inside of an IPv6 address, where Next.js looks only at some of the forms:
    // `::ffff:0:1.2.3.4`, `::1.2.3.4` (also `::` and `::1`), and NAT64 of a local network.
    ([0, 0, 0, 0, 0xffff, 0, 0, 0], 96),
    ([0, 0, 0, 0, 0, 0, 0, 0], 96),
    ([0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48),
    // Not in `ipaddr.js` either: site-local, documentation, segment routing and a second one to discard.
    ([0xfec0, 0, 0, 0, 0, 0, 0, 0], 10),
    ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),
    ([0x5f00, 0, 0, 0, 0, 0, 0, 0], 16),
    ([0x100, 0, 0, 1, 0, 0, 0, 0], 64),
];

/// `isPrivateIp` (`server/is-private-ip.ts`): whether an address is of this machine, of a network that
/// only some can reach, or of nobody.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_private_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_private_v4(ip),
            None => is_private_v6(ip),
        },
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    V4.iter().any(|(network, bits)| {
        (ip.to_bits() ^ Ipv4Addr::from(*network).to_bits()).leading_zeros() >= *bits
    })
}

fn is_private_v6(ip: Ipv6Addr) -> bool {
    V6.iter().any(|(network, bits)| {
        (ip.to_bits() ^ Ipv6Addr::from(*network).to_bits()).leading_zeros() >= *bits
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_7_private_addresses_are_those_of_next_js() {
        let golden = include_str!("../../../../fixtures/images/rules/expected.images.json");
        let golden: serde_json::Value = serde_json::from_str(golden).expect("JSON");
        let cases = golden["addresses"].as_array().expect("a list");
        assert!(cases.len() > 80);
        for case in cases {
            let address = case["address"].as_str().expect("text");
            // Reviewed differences: we refuse a little more.
            let more = ["::2", "fec0::1", "100:0:0:1::1"].contains(&address);
            let expected = case["private"] == true || more;
            assert_eq!(
                is_private(address.parse().expect("an address")),
                expected,
                "{address}"
            );
        }
    }

    #[test]
    fn sec_7_an_ipv4_address_in_an_ipv6_address() {
        for address in [
            "::127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b:1::a00:1",
            "168.63.129.16",
        ] {
            assert!(
                is_private(address.parse().expect("an address")),
                "{address}"
            );
        }
    }
}
