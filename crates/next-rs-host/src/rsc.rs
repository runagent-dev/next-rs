//! Requests of the App Router client for RSC data instead of HTML.

use http::{HeaderMap, HeaderValue, Method, Request};
use next_rs_protocol::Kind;
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::headers::text;

const PREFETCH: &str = "next-router-prefetch";
const SEGMENT: &str = "next-router-segment-prefetch";
const STATE_TREE: &str = "next-router-state-tree";
const NEXT_URL: &str = "next-url";
const PARAM: &str = "_rsc";

pub fn is_rsc(headers: &HeaderMap) -> bool {
    text(headers, "rsc") == Some("1")
}

/// `AppPageRouteModule.normalizeUrl`: a path that ends in `.rsc` asks a page for RSC data too. The end
/// stays a part of the path, so it names no other page.
pub fn mark<T>(kind: Kind, request: &mut Request<T>) {
    let path = request.uri().path();
    // The build and the client use this case only.
    if kind == Kind::AppPage && path.strip_suffix(".rsc").is_some() {
        let one = HeaderValue::from_static("1");
        request.headers_mut().insert("rsc", one);
    }
}

/// `getIsPossibleServerAction` (`server/lib/server-action-request-meta.ts`): such a request reaches
/// the page, whatever its method.
pub fn may_be_action(method: &Method, headers: &HeaderMap) -> bool {
    let content_type = text(headers, "content-type").unwrap_or_default();
    method == Method::POST
        && (headers.contains_key("next-action")
            || content_type == "application/x-www-form-urlencoded"
            || content_type.starts_with("multipart/form-data"))
}

/// The output that holds the RSC data of the prerendered page `pathname`, or `None` when only the
/// app can answer (a runtime prefetch).
pub fn output(pathname: &str, base_path: &str, headers: &HeaderMap) -> Option<String> {
    let page = if pathname == "/" || pathname == base_path {
        format!("{base_path}/index")
    } else {
        pathname.to_owned()
    };
    match (text(headers, SEGMENT), text(headers, PREFETCH)) {
        (_, Some("2" | "3" | "4")) => None,
        (Some(segment), _) => Some(format!("{page}.segments{segment}.segment.rsc")),
        (None, _) => Some(format!("{page}.rsc")),
    }
}

/// Where to redirect an RSC request whose `_rsc` parameter does not match its headers. Without the
/// check, a cache that ignores `Vary` could keep RSC data for a page (`base-server.ts`,
/// `renderToResponseWithComponentsImpl`).
pub fn wrong_param(url: &Url, headers: &HeaderMap) -> Option<String> {
    let prefetch = text(headers, PREFETCH).filter(|v| matches!(*v, "1" | "2" | "3" | "4"));
    let others = [SEGMENT, STATE_TREE, NEXT_URL].map(|name| text(headers, name));
    let input = (prefetch.is_some() || others.iter().any(Option::is_some)).then(|| {
        let [segment, tree, next_url] = others.map(|v| v.unwrap_or("0"));
        format!("{},{segment},{tree},{next_url}", prefetch.unwrap_or("0"))
    });
    let expected = input.as_deref().map_or_default(hash);
    let actual = url.query_pairs().find(|(key, _)| key == PARAM);
    if let Some((_, actual)) = actual
        && (actual == expected || actual == input.as_deref().map_or_default(short_hash))
    {
        return None;
    }
    // `setCacheBustingSearchParamWithHash` leaves the other parameters as they are.
    let mut pairs: Vec<String> = url
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| {
            let value = pair.strip_prefix(PARAM);
            !pair.is_empty() && !value.is_some_and(|rest| rest.starts_with('='))
        })
        .map(str::to_owned)
        .collect();
    pairs.push(if expected.is_empty() {
        PARAM.to_owned()
    } else {
        format!("{PARAM}={expected}")
    });
    Some(format!("{}?{}", url.path(), pairs.join("&")))
}

/// `computeCacheBustingSearchParam`: 96 bits of SHA-256 in the URL form of base64.
fn hash(input: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let digest = Sha256::digest(input.as_bytes());
    // 12 bytes are 16 characters, with no padding.
    digest[..12]
        .chunks(3)
        .flat_map(|b| {
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            [18, 12, 6, 0].map(|shift| char::from(ALPHABET[(n >> shift & 63) as usize]))
        })
        .collect()
}

/// `computeLegacyCacheBustingSearchParam`: browsers use it on pages without HTTPS.
fn short_hash(input: &str) -> String {
    let mut hash = input.encode_utf16().fold(5381_u32, |hash, unit| {
        hash.wrapping_mul(33).wrapping_add(u32::from(unit))
    });
    let mut digits = vec![];
    while hash > 0 {
        digits.push(char::from_digit(hash % 36, 36).unwrap_or('0'));
        hash /= 36;
    }
    digits.iter().rev().take(5).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (k, v) in pairs {
            out.insert(*k, HeaderValue::from_static(v));
        }
        out
    }

    fn wrong(url: &str, pairs: &[(&'static str, &'static str)]) -> Option<String> {
        wrong_param(&Url::parse(url).expect("url"), &headers(pairs))
    }

    /// The hashes are from `computeCacheBustingSearchParam` and
    /// `computeLegacyCacheBustingSearchParam` of the pinned Next.js.
    #[test]
    fn rte_2_the_rsc_parameter_must_match_the_headers() {
        assert_eq!(wrong("http://a/x?_rsc", &[]), None);
        assert_eq!(wrong("http://a/x?a=1", &[]).as_deref(), Some("/x?a=1&_rsc"));
        let prefetch = [(PREFETCH, "1")];
        let fixed = wrong("http://a/x?_rsc=old&b=%20", &prefetch).expect("redirect");
        assert_eq!(fixed, "/x?b=%20&_rsc=HEAvJdHAQJrUAe2K");
        assert_eq!(wrong(&format!("http://a{fixed}"), &prefetch), None);
        let segment = [(PREFETCH, "1"), (SEGMENT, "/_tree")];
        assert_eq!(wrong("http://a/?_rsc=_i_aeImnuN6u1u1r", &segment), None);
        assert_eq!(wrong("http://a/?_rsc=1r34m", &segment), None);
    }

    #[test]
    fn rte_2_rsc_requests_map_to_the_data_of_the_page() {
        let of = |path, pairs: &[(&'static str, &'static str)]| output(path, "/b", &headers(pairs));
        assert_eq!(of("/b", &[]).as_deref(), Some("/b/index.rsc"));
        assert_eq!(of("/b/x", &[(PREFETCH, "1")]).as_deref(), Some("/b/x.rsc"));
        assert_eq!(
            of("/b/x", &[(PREFETCH, "1"), (SEGMENT, "/_tree")]).as_deref(),
            Some("/b/x.segments/_tree.segment.rsc")
        );
        assert_eq!(of("/b/x", &[(PREFETCH, "2")]), None);
    }
}
