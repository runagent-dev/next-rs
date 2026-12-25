//! Headers of an image.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::Format;

/// `getMaxAge` (`image-optimizer/get-max-age.ts`): how long the source of an image may be kept.
#[must_use]
pub fn max_age(cache_control: &str) -> i64 {
    // RFC 9111, Section 1.2.2
    const MOST: i64 = 1 << 31;
    let value = |wanted: &str| {
        let values = cache_control.split(',').filter_map(|directive| {
            let mut parts = directive.trim().split('=');
            let is_wanted = parts.next()?.eq_ignore_ascii_case(wanted);
            is_wanted.then(|| parts.next().unwrap_or_default())
        });
        // The last one counts.
        values
            .fold(None, |_, value| Some(value))
            .filter(|value| !value.is_empty())
    };
    let age = value("s-maxage").or_else(|| value("max-age"));
    let age = age.unwrap_or_default();
    let quoted = age.strip_prefix('"').and_then(|age| age.strip_suffix('"'));
    parse_int(quoted.unwrap_or(age)).map_or(0, |n| n.min(MOST))
}

/// `parseInt(text, 10)`
fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (sign, digits) = match text.strip_prefix(['-', '+']) {
        Some(rest) if text.starts_with('-') => (-1, rest),
        Some(rest) => (1, rest),
        None => (1, text),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit());
    let digits = &digits[..end.unwrap_or(digits.len())];
    if digits.is_empty() {
        return None;
    }
    // More digits than fit are more than the most.
    Some(sign * digits.parse::<i64>().unwrap_or(i64::MAX))
}

/// What `encodeURIComponent` leaves, without what the package `content-disposition` encodes on top.
const EXTENDED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~');

/// The `content-disposition` of the image at `url`: `getFileNameWithExtension` and the package
/// `content-disposition`. The value is Latin-1, as Node sends it.
#[must_use]
pub fn content_disposition(kind: &str, url: &str, format: Format) -> Vec<u8> {
    let path = url.split('?').next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    let name = if last.is_empty() {
        "image.bin".to_owned()
    } else {
        let stem = last.split('.').next().unwrap_or_default();
        format!("{stem}.{}", format.extension())
    };
    let mut out = format!("{kind}; filename=\"").into_bytes();
    let mut is_exact = true;
    for c in name.chars() {
        if let Ok(byte @ (0x20..=0x7e | 0xa0..)) = u8::try_from(c) {
            if matches!(byte, b'"' | b'\\') {
                out.push(b'\\');
            }
            out.push(byte);
        } else {
            is_exact = false;
            out.extend(std::iter::repeat_n(b'?', c.len_utf16()));
        }
    }
    out.push(b'"');
    // A client could decode what looks encoded.
    let bytes = name.as_bytes();
    let looks_encoded = bytes
        .windows(3)
        .any(|w| w[0] == b'%' && w[1].is_ascii_hexdigit() && w[2].is_ascii_hexdigit());
    if !is_exact || looks_encoded {
        out.extend(b"; filename*=UTF-8''");
        out.extend(utf8_percent_encode(&name, EXTENDED).to_string().bytes());
    }
    out
}
