//! Destinations of rewrites and redirects (`destination.ts`).

use std::collections::BTreeMap;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use regress::Match;
use url::{Url, form_urlencoded};

use crate::conditions::Captures;

/// The groups of a match: by number (index 0 is group 1) and by name. A group that did not take
/// part is `None`.
pub struct Groups {
    pub numbered: Vec<Option<String>>,
    pub named: BTreeMap<String, Option<String>>,
}

impl Groups {
    pub fn new(m: &Match, text: &str) -> Self {
        Self {
            numbered: m
                .groups()
                .skip(1)
                .map(|range| range.map(|r| text[r].to_owned()))
                .collect(),
            named: m
                .named_groups()
                .map(|(name, range)| (name.to_owned(), range.map(|r| text[r].to_owned())))
                .collect(),
        }
    }

    /// Whether a placeholder name means a group, and not a condition.
    fn has(&self, key: &str) -> bool {
        self.named.contains_key(key)
            || key
                .parse::<usize>()
                .is_ok_and(|n| (1..=self.numbered.len()).contains(&n))
    }

    /// The value for a placeholder name: a group first, then a captured condition.
    fn get<'a>(&'a self, key: &str, captures: &'a Captures) -> Option<&'a str> {
        if let Ok(n) = key.parse::<usize>()
            && let Some(group) = n.checked_sub(1).and_then(|i| self.numbered.get(i))
        {
            return Some(group.as_deref().unwrap_or_default());
        }
        self.named
            .get(key)
            .map(|group| group.as_deref().unwrap_or_default())
            .or_else(|| captures.get(key).map(String::as_str))
    }
}

/// Where a filled text goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// As `@next/routing` fills everything: the value as it is.
    Anywhere,
    /// Into a URL. A value stays in its part of the URL and in its parameter: `prepareDestination`
    /// fills each part on its own.
    Url,
}

/// What would end the path that a value goes into. The value of a condition is plain text.
const IN_PATH: &AsciiSet = &CONTROLS.add(b'?').add(b'\\');
/// What would end the parameter or change in it: the page gets the value as the path has it.
const IN_QUERY: &AsciiSet = &CONTROLS.add(b'&').add(b'+').add(b'#').add(b'%');

/// `replaceDestination`: fills `$1` and `$name` in one pass, so that captured text such as `$2` is
/// never filled again. The longest name wins; `$1` does not match in `$12`.
pub fn replace(destination: &str, groups: &Groups, captures: &Captures, place: Place) -> String {
    let mut keys: Vec<String> = captures.keys().cloned().collect();
    keys.extend((1..=groups.numbered.len()).map(|n| n.to_string()));
    keys.extend(groups.named.keys().cloned());
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));

    let mut out = String::with_capacity(destination.len());
    let mut rest = destination;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let key = keys.iter().find(|key| {
            after.strip_prefix(key.as_str()).is_some_and(|tail| {
                let is_number = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
                !(is_number && tail.starts_with(|c: char| c.is_ascii_digit()))
            })
        });
        if let Some((key, value)) = key.and_then(|k| Some((k, groups.get(k, captures)?))) {
            // The question mark of the destination itself: that of a value is encoded.
            let in_query = out.contains('?');
            let encode = match (place, in_query, groups.has(key)) {
                (Place::Anywhere, ..) | (_, false, true) => None,
                (_, false, false) => Some(IN_PATH),
                (_, true, _) => Some(IN_QUERY),
            };
            match encode {
                Some(set) => out.extend(utf8_percent_encode(value, set)),
                None => out.push_str(value),
            }
            rest = &after[key.len()..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Whether a filled path has a segment that `Url` would resolve, such as `..` from the value of a
/// condition. `next start` keeps it as text, which no route has.
pub fn climbs(destination: &str) -> bool {
    let path = destination.split(['?', '#']).next().unwrap_or_default();
    path.split('/').any(|segment| {
        let plain = segment.to_ascii_lowercase().replace("%2e", ".");
        plain == "." || plain == ".."
    })
}

/// `isExternalDestination`
pub fn is_external(destination: &str) -> bool {
    destination.starts_with("http://") || destination.starts_with("https://")
}

/// `applyDestination`, for a destination on this site: sets the path and merges the query.
pub fn apply(url: &Url, destination: &str, repeat: bool) -> Url {
    let mut out = url.clone();
    // A `#` ends the path only when the text of a condition has one.
    let end = if repeat { &['?', '#'][..] } else { &['?'] };
    out.set_path(destination.split(end).next().unwrap_or_default());
    merge_query(&mut out, destination, repeat);
    out
}

/// `mergeDestinationQueryIntoUrl`: `searchParams.set` for each parameter of the destination, so the
/// last value of a name wins. With `repeat` a name keeps all its values, as with `Object.assign` of
/// parsed queries in `next start` (`server/lib/router-utils/resolve-routes.ts`).
pub fn merge_query(url: &mut Url, destination: &str, repeat: bool) {
    // `destination.split('?')[1]`: text after a second `?` is dropped.
    let Some(search) = destination.split('?').nth(1).filter(|s| !s.is_empty()) else {
        return;
    };
    let mut own: Vec<(String, Vec<String>)> = vec![];
    for (key, value) in form_urlencoded::parse(search.as_bytes()).into_owned() {
        match own.iter_mut().find(|(k, _)| *k == key) {
            Some((_, values)) if repeat => values.push(value),
            Some((_, values)) => *values = vec![value],
            None => own.push((key, vec![value])),
        }
    }
    for (key, values) in own {
        let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        // The first pair of that name keeps its place, and the others go.
        let first = pairs.iter().position(|(k, _)| *k == key);
        pairs.retain(|(k, _)| *k != key);
        let at = first.unwrap_or(pairs.len());
        pairs.splice(at..at, values.into_iter().map(|v| (key.clone(), v)));
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
}

/// `isRedirectStatus` and `hasRedirectHeaders`
pub fn is_redirect(status: Option<u16>, headers: &[(String, String)]) -> bool {
    status.is_some_and(|s| (300..400).contains(&s))
        && headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("location") || k.eq_ignore_ascii_case("refresh"))
}

/// `resolveRedirectLocationWithRequestQuery`: keeps the request's query when the location has none.
pub fn location_with_query(location: &str, request: &Url) -> String {
    let Some(search) = request.query().filter(|q| !q.is_empty()) else {
        return location.to_owned();
    };
    let Ok(mut resolved) = request.join(location) else {
        return location.to_owned();
    };
    if resolved.query().is_some_and(|q| !q.is_empty()) {
        return location.to_owned();
    }
    resolved.set_query(Some(search));
    if resolved.origin() != request.origin() {
        return resolved.into();
    }
    resolved[url::Position::BeforePath..].to_owned()
}
