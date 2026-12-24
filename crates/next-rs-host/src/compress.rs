//! gzip, when the client accepts it: what `next start` does through its `compression` package.

use std::io::Write as _;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use http::{HeaderMap, HeaderValue, Method, Response, header};
use http_body_util::BodyExt as _;
use hyper::body::{Body as HttpBody, Frame};

use crate::body::{Body, Error};
use crate::headers::text;

/// A smaller body is not worth it.
const THRESHOLD: u64 = 1024;

/// Whether the client accepts gzip.
pub fn accepts_gzip(headers: &HeaderMap) -> bool {
    text(headers, "accept-encoding").is_some_and(|accepted| {
        accepted.split(',').any(|coding| {
            let mut parts = coding.split(';').map(str::trim);
            let name = parts.next().unwrap_or_default();
            let refused = parts.any(|p| {
                p.strip_prefix("q=")
                    .is_some_and(|q| q.parse::<f32>().is_ok_and(|q| q <= 0.0))
            });
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !refused
        })
    })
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
pub fn apply(method: &Method, accepts: bool, mut response: Response<Body>) -> Response<Body> {
    let headers = response.headers();
    let compressible = text(headers, "content-type").is_some_and(is_compressible)
        && !text(headers, "cache-control").is_some_and(|v| v.contains("no-transform"));
    if !compressible || response.status() == http::StatusCode::NOT_MODIFIED {
        return response;
    }
    let small = text(headers, "content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|length| length < THRESHOLD);
    let encoded = headers.contains_key(header::CONTENT_ENCODING);
    let partial = headers.contains_key(header::CONTENT_RANGE);
    let empty =
        response.status() == http::StatusCode::NO_CONTENT || response.body().is_end_stream();
    // Also when we do not compress: a cache must know that the header matters.
    let headers = response.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if !accepts || empty || small || encoded || partial || method == Method::HEAD {
        return response;
    }
    headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    headers.remove(header::CONTENT_LENGTH);
    // A range of the compressed bytes would be another thing than a range of the file.
    headers.remove(header::ACCEPT_RANGES);
    response.map(|body| {
        Gzip {
            body,
            encoder: Some(GzEncoder::new(Vec::new(), Compression::new(6))),
        }
        .boxed_unsync()
    })
}

struct Gzip {
    body: Body,
    /// `None` after the end.
    encoder: Option<GzEncoder<Vec<u8>>>,
}

impl HttpBody for Gzip {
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
            let rest = match self.encoder.take().map(GzEncoder::finish) {
                Some(Ok(rest)) => rest,
                Some(Err(e)) => return Poll::Ready(Some(Err(e.into()))),
                None => return Poll::Ready(None),
            };
            return Poll::Ready(Some(Ok(Frame::data(rest.into()))));
        };
        let (Ok(data), Some(encoder)) = (frame.into_data(), self.encoder.as_mut()) else {
            // Trailers: nothing sends them, and gzip has ended the data before.
            return self.poll_frame(cx);
        };
        // The flush keeps streaming: each part leaves as soon as the app sends it (RTE-4).
        let written = encoder.write_all(&data).and_then(|()| encoder.flush());
        if let Err(e) = written {
            return Poll::Ready(Some(Err(e.into())));
        }
        let out = std::mem::take(encoder.get_mut());
        Poll::Ready(Some(Ok(Frame::data(out.into()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rte_2_accept_encoding_is_read_with_its_weights() {
        for (value, expected) in [
            ("gzip, br", true),
            ("br;q=1.0, GZIP;q=0.5", true),
            ("*", true),
            ("gzip;q=0", false),
            ("br", false),
            ("", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("accept-encoding", HeaderValue::from_static(value));
            assert_eq!(accepts_gzip(&headers), expected, "{value}");
        }
    }
}
