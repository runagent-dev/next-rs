//! SEC-3: `x-forwarded-*` headers count only when a configured proxy sent them.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use http::{HeaderMap, HeaderName, HeaderValue, header};

/// An address range such as `10.0.0.0/8`, or one address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    address: IpAddr,
    bits: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadNetwork(String);

impl fmt::Display for BadNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is not an address or a range such as 10.0.0.0/8",
            self.0
        )
    }
}

impl std::error::Error for BadNetwork {}

impl FromStr for Network {
    type Err = BadNetwork;

    fn from_str(text: &str) -> Result<Self, BadNetwork> {
        let bad = || BadNetwork(text.to_owned());
        let (address, bits) = match text.split_once('/') {
            Some((address, bits)) => (address, Some(bits.parse::<u8>().map_err(|_| bad())?)),
            None => (text, None),
        };
        let address: IpAddr = address.parse().map_err(|_| bad())?;
        let all = if address.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(all);
        if bits > all {
            return Err(bad());
        }
        // `::ffff:10.0.0.1` is 10.0.0.1, and addresses of clients are compared in that form.
        if let (IpAddr::V4(address), 96..=128, true) =
            (address.to_canonical(), bits, address.is_ipv6())
        {
            let address = IpAddr::V4(address);
            return Ok(Self {
                address,
                bits: bits - 96,
            });
        }
        Ok(Self { address, bits })
    }
}

impl Network {
    fn contains(&self, address: IpAddr) -> bool {
        match (self.address, address.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let shift = 32 - u32::from(self.bits);
                (a.to_bits() ^ b.to_bits()).checked_shr(shift).unwrap_or(0) == 0
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let shift = 128 - u32::from(self.bits);
                (a.to_bits() ^ b.to_bits()).checked_shr(shift).unwrap_or(0) == 0
            }
            _ => false,
        }
    }
}

const FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const PORT: HeaderName = HeaderName::from_static("x-forwarded-port");
const PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");

/// Removes the headers of a client that is not a trusted proxy.
pub fn distrust(headers: &mut HeaderMap, peer: SocketAddr, trusted: &[Network]) {
    let ip = peer.ip().to_canonical();
    if !trusted.iter().any(|network| network.contains(ip)) {
        let names = headers.keys();
        // All of them, also `x-forwarded-prefix` and those that only some proxies know.
        let ours = names.filter(|name| name.as_str().starts_with("x-forwarded-"));
        for name in ours.cloned().collect::<Vec<_>>() {
            headers.remove(name);
        }
        headers.remove(header::FORWARDED);
    }
}

/// Sets the headers that `next start` sets (`server/base-server.ts`), after routing.
pub fn set(headers: &mut HeaderMap, peer: SocketAddr, port: u16) {
    let ip = peer.ip().to_canonical();
    // A proxy can add a line of its own instead of extending the one that the client sent. As bytes:
    // a client must not be able to break the list with other characters.
    let own = ip.to_string();
    let mut chain: Vec<&[u8]> = headers
        .get_all(FOR)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    chain.push(own.as_bytes());
    if let Ok(chain) = HeaderValue::from_bytes(&chain.join(&b", "[..])) {
        headers.insert(FOR, chain);
    }
    set_missing(headers, peer, port, "localhost");
}

/// Sets those that middleware took away, as `next start` does again before the page.
/// `own` is the name of this server, for a request without a host.
pub fn set_missing(headers: &mut HeaderMap, peer: SocketAddr, port: u16, own: &str) {
    if !headers.contains_key(FOR)
        && let Ok(ip) = HeaderValue::from_str(&peer.ip().to_canonical().to_string())
    {
        headers.insert(FOR, ip);
    }
    if !headers.contains_key(HOST) {
        let host = headers.get(header::HOST).cloned();
        if let Some(host) = host.or_else(|| HeaderValue::from_str(own).ok()) {
            headers.insert(HOST, host);
        }
    }
    if !headers.contains_key(PORT) {
        headers.insert(PORT, HeaderValue::from(port));
    }
    if !headers.contains_key(PROTO) {
        headers.insert(PROTO, HeaderValue::from_static("http"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(peer: &str, trusted: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("app.example"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("1.2.3.4"));
        headers.insert("x-forwarded-host", HeaderValue::from_static("evil.example"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        let trusted: Vec<Network> = trusted
            .iter()
            .map(|n| n.parse().expect("network"))
            .collect();
        let peer = peer.parse().expect("peer");
        distrust(&mut headers, peer, &trusted);
        set(&mut headers, peer, 3000);
        headers
    }

    #[test]
    fn sec_3_a_client_cannot_set_forwarded_headers() {
        let headers = request("9.9.9.9:1", &["10.0.0.0/8"]);
        assert_eq!(headers["x-forwarded-for"], "9.9.9.9");
        assert_eq!(headers["x-forwarded-host"], "app.example");
        assert_eq!(headers["x-forwarded-proto"], "http");
        assert_eq!(headers["x-forwarded-port"], "3000");
    }

    #[test]
    fn sec_3_a_trusted_proxy_can() {
        for (peer, network) in [
            ("10.1.2.3:1", "10.0.0.0/8"),
            ("[::ffff:10.1.2.3]:1", "10.1.2.3"),
            ("10.1.2.3:1", "::ffff:10.1.2.3"),
            ("[::ffff:10.1.2.3]:1", "::ffff:10.0.0.0/104"),
            ("[fd00::1]:1", "fd00::/8"),
            ("8.8.8.8:1", "0.0.0.0/0"),
        ] {
            let headers = request(peer, &[network]);
            assert_eq!(headers["x-forwarded-host"], "evil.example", "{peer}");
            assert_eq!(headers["x-forwarded-proto"], "https", "{peer}");
            let chain = headers["x-forwarded-for"].to_str().expect("text");
            assert!(chain.starts_with("1.2.3.4, "), "{chain}");
        }
    }

    #[test]
    fn sec_3_every_line_of_the_chain_counts() {
        let trusted: Vec<Network> = vec!["10.0.0.0/8".parse().expect("network")];
        for first in [&b"6.6.6.6"[..], b"\xff"] {
            let mut headers = HeaderMap::new();
            headers.append(FOR, HeaderValue::from_bytes(first).expect("value"));
            headers.append(FOR, HeaderValue::from_static("1.2.3.4"));
            let peer = "10.0.0.1:1".parse().expect("peer");
            distrust(&mut headers, peer, &trusted);
            set(&mut headers, peer, 3000);
            let expected = [first, b", 1.2.3.4, 10.0.0.1"].concat();
            assert_eq!(headers.get_all(FOR).iter().count(), 1);
            assert_eq!(headers[FOR].as_bytes(), expected);
        }
    }

    #[test]
    fn sec_3_a_wrong_network_is_an_error() {
        for text in ["10.0.0.0/33", "ten", "10.0.0.0/", "::1/129"] {
            assert!(text.parse::<Network>().is_err(), "{text}");
        }
    }
}
