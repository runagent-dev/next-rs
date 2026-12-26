//! gzip or deflate, when the client accepts it: what `next start` does through its `compression` package.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use http::{HeaderMap, HeaderValue, Method, Response, header};
use http_body_util::BodyExt as _;
use hyper::body::{Body as HttpBody, Frame};

use crate::body::{Body, Error};
use crate::headers::text;

/// The package `vary`, which `compression` uses: one header with everything.
fn add_vary(headers: &mut HeaderMap) {
    const NAME: &[u8] = b"Accept-Encoding";
    let old: Vec<&[u8]> = headers
        .get_all(header::VARY)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    let old = old.join(&b", "[..]);
    let mut names = old.split(|b| *b == b',').map(<[u8]>::trim_ascii);
    let has = names.any(|name| name == b"*" || name.eq_ignore_ascii_case(NAME));
    let all = match (has, old.is_empty()) {
        (true, _) => old,
        (false, true) => NAME.to_vec(),
        (false, false) => [&old, NAME].join(&b", "[..]),
    };
    if let Ok(all) = HeaderValue::from_bytes(&all) {
        headers.insert(header::VARY, all);
    }
}

/// A smaller body is not worth it.
const THRESHOLD: u64 = 1024;

/// How to compress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Gzip,
    Deflate,
}

impl Coding {
    /// What the client likes best, as `compression` asks its `accepts` package. `None`: as it is.
    pub fn accepted(headers: &HeaderMap) -> Option<Self> {
        let lines = headers.get_all(header::ACCEPT_ENCODING).iter();
        let lines: Vec<&str> = lines.filter_map(|line| line.to_str().ok()).collect();
        let wanted: Vec<(String, f32)> =
            lines.iter().flat_map(|l| l.split(',')).map(weigh).collect();
        // The place in the list and the weight of a coding.
        let find = |name: &str| {
            let at = wanted.iter().position(|(n, _)| n == name);
            let at = at.or_else(|| wanted.iter().position(|(n, _)| n == "*"));
            let at = at.filter(|at| wanted[*at].1 > 0.0)?;
            Some((wanted[at].1, at))
        };
        let better = |coding: Self, name| {
            let (weight, at) = find(name)?;
            // A client that does not name `identity` likes it least.
            let than = if wanted.iter().any(|(n, _)| n == "identity") {
                find("identity")
            } else {
                None
            };
            let is_better = than.is_none_or(|(w, i)| weight > w || (weight >= w && at < i));
            is_better.then_some(coding)
        };
        // With both, `compression` never takes deflate.
        if find("gzip").is_some() {
            better(Self::Gzip, "gzip")
        } else {
            better(Self::Deflate, "deflate")
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Deflate => "deflate",
        }
    }
}

/// One coding of `Accept-Encoding` with its weight (`parseEncoding` of `negotiator`).
fn weigh(coding: &str) -> (String, f32) {
    let mut parts = coding.split(';').map(str::trim);
    let name = parts.next().unwrap_or_default().to_ascii_lowercase();
    let weight = parts.find_map(|part| {
        let (key, value) = part.split_once('=')?;
        (key == "q").then(|| value.trim().parse().unwrap_or(0.0))
    });
    (name, weight.unwrap_or(1.0))
}

/// The types that the `compressible` package accepts by their form, and the usual others.
fn is_compressible(content_type: &str) -> bool {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // A server-sent event must not wait for more bytes; the flush below sends each one.
    kind.starts_with("text/")
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
        || kind.ends_with("+text")
        || matches!(
            kind.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "application/wasm"
                | "application/x-javascript"
                | "application/manifest+json"
                | "font/ttf"
                | "font/otf"
                | "image/bmp"
                | "image/x-icon"
                | "image/vnd.microsoft.icon"
        )
}

/// Compresses the response when that helps this client.
pub fn apply(
    method: &Method,
    coding: Option<Coding>,
    mut response: Response<Body>,
) -> Response<Body> {
    let headers = response.headers();
    let compressible = text(headers, "content-type").is_some_and(is_compressible)
        && !text(headers, "cache-control").is_some_and(|v| v.contains("no-transform"));
    if !compressible || response.status() == http::StatusCode::NOT_MODIFIED {
        return response;
    }
    let small = text(headers, "content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|length| length < THRESHOLD);
    let is_encoded = headers.contains_key(header::CONTENT_ENCODING);
    let partial = headers.contains_key(header::CONTENT_RANGE);
    let empty =
        response.status() == http::StatusCode::NO_CONTENT || response.body().is_end_stream();
    // Also when we do not compress: a cache must know that the header matters.
    let headers = response.headers_mut();
    add_vary(headers);
    let Some(coding) = coding else {
        return response;
    };
    if empty || small || is_encoded || partial || method == Method::HEAD {
        return response;
    }
    let name = HeaderValue::from_static(coding.name());
    headers.insert(header::CONTENT_ENCODING, name);
    headers.remove(header::CONTENT_LENGTH);
    // A range of the compressed bytes would be another thing than a range of the file.
    headers.remove(header::ACCEPT_RANGES);
    let level = Compression::new(6);
    let encoder = Some(match coding {
        Coding::Gzip => Encoder::Gzip(GzEncoder::new(vec![], level)),
        Coding::Deflate => Encoder::Deflate(ZlibEncoder::new(vec![], level)),
    });
    response.map(|body| Compressed { body, encoder }.boxed_unsync())
}

enum Encoder {
    Gzip(GzEncoder<Vec<u8>>),
    Deflate(ZlibEncoder<Vec<u8>>),
}

impl Encoder {
    /// Compresses `data` and gives all that is ready.
    fn write(&mut self, data: &[u8]) -> io::Result<Vec<u8>> {
        fn all(encoder: &mut impl io::Write, data: &[u8]) -> io::Result<()> {
            encoder.write_all(data)?;
            encoder.flush()
        }
        let out = match self {
            Self::Gzip(encoder) => {
                all(encoder, data)?;
                encoder.get_mut()
            }
            Self::Deflate(encoder) => {
                all(encoder, data)?;
                encoder.get_mut()
            }
        };
        Ok(std::mem::take(out))
    }

    fn finish(self) -> io::Result<Vec<u8>> {
        match self {
            Self::Gzip(encoder) => encoder.finish(),
            Self::Deflate(encoder) => encoder.finish(),
        }
    }
}

struct Compressed {
    body: Body,
    /// `None` after the end.
    encoder: Option<Encoder>,
}

impl HttpBody for Compressed {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        if self.encoder.is_none() {
            return Poll::Ready(None);
        }
        let frame = match ready!(Pin::new(&mut self.body).poll_frame(cx)) {
            Some(Ok(frame)) => Some(frame),
            Some(Err(e)) => return Poll::Ready(Some(Err(e))),
            None => None,
        };
        let Some(frame) = frame else {
            let rest = match self.encoder.take().map(Encoder::finish) {
                Some(Ok(rest)) => rest,
                Some(Err(e)) => return Poll::Ready(Some(Err(e.into()))),
                None => return Poll::Ready(None),
            };
            return Poll::Ready(Some(Ok(Frame::data(rest.into()))));
        };
        let (Ok(data), Some(encoder)) = (frame.into_data(), self.encoder.as_mut()) else {
            // Trailers: nothing sends them, and the encoder has ended the data before.
            return self.poll_frame(cx);
        };
        // The flush keeps streaming: each part leaves as soon as the app sends it (RTE-4).
        let out = encoder.write(&data);
        Poll::Ready(Some(
            out.map(|out| Frame::data(out.into())).map_err(Into::into),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rte_2_accept_encoding_is_read_with_its_weights() {
        for (value, expected) in [
            ("gzip, br", Some(Coding::Gzip)),
            ("br;q=1.0, GZIP;q=0.5", Some(Coding::Gzip)),
            ("*", Some(Coding::Gzip)),
            ("gzip;q=0", None),
            ("br", None),
            ("", None),
            ("deflate", Some(Coding::Deflate)),
            ("deflate, gzip;q=0.1", Some(Coding::Gzip)),
            ("identity, gzip", None),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("accept-encoding", HeaderValue::from_static(value));
            assert_eq!(Coding::accepted(&headers), expected, "{value}");
        }
    }
}
