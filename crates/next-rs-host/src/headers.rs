//! Headers that must not pass from a client to the app, or from one connection to another.

use http::{HeaderMap, HeaderName, header};

/// Says to the worker what to run. Ours alone.
pub const INVOKE: HeaderName = HeaderName::from_static("x-next-rs");

pub const NO_STORE: &str = "private, no-cache, no-store, max-age=0, must-revalidate";

pub const PREFETCH: &str = "x-middleware-prefetch";

/// `INTERNAL_HEADERS` of `server/lib/server-ipc/utils.ts` (16.5.3), and those that switch the
/// handlers into the mode of a hosting platform.
const INTERNAL: [&str; 16] = [
    "x-middleware-rewrite",
    "x-middleware-redirect",
    "x-middleware-set-cookie",
    "x-middleware-skip",
    "x-middleware-override-headers",
    "x-middleware-next",
    "x-now-route-matches",
    "x-matched-path",
    "x-nextjs-data",
    "x-next-internal-go-token",
    "x-nextjs-switchyard-connection",
    "x-next-resume-state-length",
    "next-resume",
    "x-invoke-path",
    "x-invoke-query",
    "x-invoke-output",
];

/// SEC-2. `HeaderMap` holds names in lower case, so the case that a client used does not matter.
pub fn remove_internal(headers: &mut HeaderMap) {
    remove(headers, |name| {
        INTERNAL.contains(&name)
            // The client router asks with it for data that a cache can have.
            || (name.starts_with("x-middleware-") && name != PREFETCH)
            || name.starts_with("x-next-rs")
    });
}

/// RFC 9110, 7.6.1: headers about one connection, including those that `Connection` names. A client
/// cannot name those that say who it is and what it wants: a proxy or we set them.
pub fn remove_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<String> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .collect();
    remove(headers, |name| {
        matches!(
            name,
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) || (named.iter().any(|n| n == name)
            && !matches!(name, "host" | "forwarded")
            && !name.starts_with("x-forwarded-"))
    });
}

fn remove(headers: &mut HeaderMap, unwanted: impl Fn(&str) -> bool) {
    let names: Vec<HeaderName> = headers
        .keys()
        .filter(|name| unwanted(name.as_str()))
        .cloned()
        .collect();
    for name in names {
        headers.remove(name);
    }
}

/// The value of a header when it is text.
pub fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The value of a cookie, as it was sent.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| {
                let name = HeaderName::from_bytes(k.as_bytes()).expect("name");
                (name, HeaderValue::from_str(v).expect("value"))
            })
            .collect()
    }

    #[test]
    fn sec_2_internal_headers_are_removed_in_any_case() {
        let mut headers = map(&[
            ("X-Matched-Path", "/admin"),
            ("Next-Resume", "1"),
            ("x-MIDDLEWARE-anything", "1"),
            ("X-Next-Rs", "{}"),
            ("x-now-route-matches", "a"),
            ("accept", "*/*"),
        ]);
        remove_internal(&mut headers);
        assert_eq!(headers, map(&[("accept", "*/*")]));
    }

    #[test]
    fn sec_2_headers_that_connection_names_are_removed() {
        let mut headers = map(&[("connection", "close, X-Hop"), ("x-hop", "1"), ("a", "b")]);
        remove_hop_by_hop(&mut headers);
        assert_eq!(headers, map(&[("a", "b")]));
        let identity = [("x-forwarded-for", "1.2.3.4"), ("host", "a")];
        let mut headers = map(&identity);
        headers.insert(
            "connection",
            HeaderValue::from_static("x-forwarded-for, Host"),
        );
        remove_hop_by_hop(&mut headers);
        assert_eq!(headers, map(&identity));
    }

    #[test]
    fn cac_1_the_draft_mode_cookie_is_found_among_others() {
        let headers = map(&[("cookie", "a=1; __prerender_bypass=x=y; b=2")]);
        assert_eq!(cookie(&headers, "__prerender_bypass"), Some("x=y"));
        assert_eq!(cookie(&headers, "bypass"), None);
    }
}
