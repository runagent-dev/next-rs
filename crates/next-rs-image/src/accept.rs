//! `mediaType` of the package `@hapi/accept`, for the few types that we can make.

use std::cmp::Ordering;

use crate::Format;

/// One entry of an `accept` header.
struct Wish {
    kind: String,
    subtype: String,
    quality: f64,
    /// The parameters other than `q`, as they came.
    params: Vec<String>,
}

impl Wish {
    fn new(text: &str) -> Result<Option<Self>, Invalid> {
        let mut parts = text.split(';');
        let token = parts.next().unwrap_or_default().to_lowercase();
        let Some((kind, subtype)) = token.split_once('/') else {
            return Ok(None);
        };
        if kind.is_empty() || subtype.is_empty() {
            return Ok(None);
        }
        let mut wish = Self {
            kind: kind.to_owned(),
            subtype: subtype.to_owned(),
            quality: 1.0,
            params: vec![],
        };
        for part in parts {
            match part.split('=').collect::<Vec<_>>()[..] {
                [_, ""] => return Err(Invalid),
                ["q" | "Q", value] => wish.quality = quality(value),
                [_, _] => wish.params.push(part.to_owned()),
                _ => return Err(Invalid),
            }
        }
        Ok(Some(wish))
    }

    fn is(&self, format: Format) -> bool {
        format.mime().split_once('/') == Some((&self.kind, &self.subtype))
    }
}

/// The header is not valid. Next.js fails then, and we act as if the client had no wish.
struct Invalid;

/// `parseFloat`, and 1 for anything that is not a quality.
fn quality(text: &str) -> f64 {
    let is_part = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+');
    let end = text.find(|c| !is_part(c)).unwrap_or(text.len());
    let number = text[..end].parse::<f64>().unwrap_or(1.0);
    if number > 1.0 || (number < 0.001 && number != 0.0) {
        1.0
    } else {
        number
    }
}

/// `a` before `b`, with `*` after every name.
fn by_name(a: &str, b: &str) -> Ordering {
    (a == "*").cmp(&(b == "*")).then_with(|| a.cmp(b))
}

fn sort(a: &Wish, b: &Wish) -> Ordering {
    b.quality
        .total_cmp(&a.quality)
        .then_with(|| by_name(&a.kind, &b.kind))
        .then_with(|| by_name(&a.subtype, &b.subtype))
        .then_with(|| b.params.len().cmp(&a.params.len()))
}

/// `getSupportedMimeType`: the format of `offered` that the client likes most. It must name the format:
/// a browser that only says `*/*` may not know it.
pub fn choose(offered: &[Format], accept: &str) -> Option<Format> {
    let plain: String = accept
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t'))
        .collect();
    let wishes: Result<Vec<_>, _> = plain
        .split(',')
        .filter(|part| !part.is_empty())
        .map(Wish::new)
        .collect();
    let wishes: Vec<Wish> = wishes.ok()?.into_iter().flatten().collect();
    // Whether the header has something to say about a format itself.
    let is_named = |format: &Format| wishes.iter().any(|wish| wish.is(*format));
    let mut sorted: Vec<&Wish> = wishes.iter().filter(|w| w.quality > 0.0).collect();
    sorted.sort_by(|a, b| sort(a, b));
    let best = sorted.iter().find_map(|wish| {
        let any = wish.kind == "*" || (wish.kind == "image" && wish.subtype == "*");
        let mut offered = offered.iter().copied();
        if any {
            offered.find(|format| !is_named(format))
        } else {
            offered.find(|format| wish.is(*format))
        }
    })?;
    accept.contains(best.mime()).then_some(best)
}
