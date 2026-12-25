//! Static files, with the headers that `next start` sends (its `send` package, 0.18).

use std::io::{self, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use tokio::fs::File;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use crate::body::{self, Body};
use crate::headers::{NO_STORE, text};

/// Sends `path`. The caller took it from the manifest, never from the request.
pub async fn send(
    method: &Method,
    request: &HeaderMap,
    path: &Path,
    content_type: &str,
    immutable: bool,
    etags: bool,
) -> io::Result<Response<Body>> {
    let mut file = File::open(path).await?;
    let meta = file.metadata().await?;
    let (size, modified) = (meta.len(), meta.modified()?);
    // Rounded, as `Stats.mtime` of Node is.
    let since = modified
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let millis = (since + Duration::from_micros(500)).as_millis();
    let etag = format!("W/\"{size:x}-{millis:x}\"");

    let mut response = Response::new(body::empty());
    let headers = response.headers_mut();
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=0"
        }),
    );
    let last_modified = httpdate::fmt_http_date(modified);
    headers.insert(header::LAST_MODIFIED, value(&last_modified)?);
    if etags {
        headers.insert(header::ETAG, value(&etag)?);
    }
    if precondition_failed(request, etags.then_some(&*etag), modified) {
        headers.clear();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        *response.status_mut() = StatusCode::PRECONDITION_FAILED;
        return Ok(response);
    }
    if not_modified(request, etags.then_some(&*etag), Some(modified)) {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(response);
    }
    headers.insert(header::CONTENT_TYPE, value(content_type)?);

    let range = match text(request, "range") {
        Some(range) if range_applies(request, &etag, modified) => parse_range(range, size),
        _ => Range::Whole,
    };
    let (start, length) = match range {
        Range::Whole => (0, size),
        Range::Part { start, end } => {
            headers.insert(
                header::CONTENT_RANGE,
                value(&format!("bytes {start}-{end}/{size}"))?,
            );
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            (start, end - start + 1)
        }
        Range::Unsatisfiable => {
            headers.clear();
            headers.insert(header::CONTENT_RANGE, value(&format!("bytes */{size}"))?);
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            return Ok(response);
        }
    };
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    if method != Method::HEAD {
        if start > 0 {
            file.seek(SeekFrom::Start(start)).await?;
        }
        *response.body_mut() = body::reader(file.take(length));
    }
    Ok(response)
}

fn value(text: &str) -> io::Result<HeaderValue> {
    HeaderValue::from_str(text).map_err(io::Error::other)
}

/// The `fresh` package: whether the client's copy is still good.
pub fn not_modified(request: &HeaderMap, etag: Option<&str>, modified: Option<SystemTime>) -> bool {
    if text(request, "cache-control").is_some_and(|v| v.contains("no-cache")) {
        return false;
    }
    if let Some(wanted) = text(request, "if-none-match") {
        let weak = |tag: &str| tag.trim().trim_start_matches("W/").to_owned();
        return etag.is_some_and(|etag| {
            wanted.trim() == "*" || wanted.split(',').any(|tag| weak(tag) == weak(etag))
        });
    }
    match (text(request, "if-modified-since"), modified) {
        (Some(since), Some(modified)) => !newer(modified, since),
        _ => false,
    }
}

/// `isPreconditionFailure` of `send`: the client wants an answer only about the file it knows.
fn precondition_failed(request: &HeaderMap, etag: Option<&str>, modified: SystemTime) -> bool {
    if let Some(wanted) = text(request, "if-match") {
        let strong = |tag: &str| tag.trim_start_matches("W/").to_owned();
        return etag.is_none_or(|etag| {
            let mut tags = wanted.split(',').map(str::trim);
            wanted != "*" && !tags.any(|tag| strong(tag) == strong(etag))
        });
    }
    // A date that we cannot read asks for nothing.
    text(request, "if-unmodified-since")
        .is_some_and(|since| httpdate::parse_http_date(since).is_ok() && newer(modified, since))
}

/// Whether `modified` is after the HTTP date `since`, which has no fractions of a second.
fn newer(modified: SystemTime, since: &str) -> bool {
    // A date that we cannot read proves nothing, so the file counts as newer.
    !httpdate::parse_http_date(since).is_ok_and(|since| modified < since + Duration::from_secs(1))
}

/// `If-Range`: a part is useful only when the client's copy is of this same file.
fn range_applies(request: &HeaderMap, etag: &str, modified: SystemTime) -> bool {
    match text(request, "if-range") {
        None => true,
        Some(tag) if tag.contains('"') => tag == etag,
        Some(date) => !newer(modified, date),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Range {
    Whole,
    Part { start: u64, end: u64 },
    Unsatisfiable,
}

/// One range. Several, or another unit, give the whole file, as `send` does.
fn parse_range(text: &str, size: u64) -> Range {
    let Some(spec) = text.strip_prefix("bytes=") else {
        return Range::Whole;
    };
    if spec.contains(',') {
        return Range::Whole;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return Range::Whole;
    };
    let last_byte = size.saturating_sub(1);
    let range = match (first.parse::<u64>(), last.parse::<u64>()) {
        (Ok(start), Ok(end)) => (start, end.min(last_byte)),
        (Ok(start), Err(_)) if last.is_empty() => (start, last_byte),
        (Err(_), Ok(count)) if first.is_empty() => (size.saturating_sub(count), last_byte),
        _ => return Range::Whole,
    };
    if range.0 > range.1 || range.0 >= size {
        return Range::Unsatisfiable;
    }
    Range::Part {
        start: range.0,
        end: range.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cac_1_ranges_of_a_file() {
        let part = |start, end| Range::Part { start, end };
        for (text, expected) in [
            ("bytes=0-3", part(0, 3)),
            ("bytes=8-", part(8, 9)),
            ("bytes=8-99", part(8, 9)),
            ("bytes=-3", part(7, 9)),
            ("bytes=-99", part(0, 9)),
            ("bytes=10-", Range::Unsatisfiable),
            ("bytes=-0", Range::Unsatisfiable),
            ("bytes=5-2", Range::Unsatisfiable),
            ("bytes=0-1,3-4", Range::Whole),
            ("bytes=x-y", Range::Whole),
            ("lines=0-1", Range::Whole),
        ] {
            assert_eq!(parse_range(text, 10), expected, "{text}");
        }
        assert_eq!(parse_range("bytes=0-", 0), Range::Unsatisfiable);
    }

    #[test]
    fn cac_1_conditional_requests() {
        let modified = UNIX_EPOCH + Duration::from_millis(1_000_000_500);
        let check = |name: &'static str, value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, HeaderValue::from_str(value).expect("value"));
            not_modified(&headers, Some("W/\"a\""), Some(modified))
        };
        assert!(check("if-none-match", "\"x\", \"a\""));
        assert!(check("if-none-match", "*"));
        assert!(!check("if-none-match", "\"b\""));
        assert!(check(
            "if-modified-since",
            &httpdate::fmt_http_date(modified)
        ));
        let before = modified - Duration::from_secs(2);
        assert!(!check(
            "if-modified-since",
            &httpdate::fmt_http_date(before)
        ));
        assert!(!check("if-modified-since", "yesterday"));
    }
}
