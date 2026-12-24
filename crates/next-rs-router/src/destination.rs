//! Destinations of rewrites and redirects (`destination.ts`).

use std::collections::BTreeMap;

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

/// `replaceDestination`: fills `$1` and `$name` in one pass, so that captured text such as `$2` is
/// never filled again. The longest name wins; `$1` does not match in `$12`.
pub fn replace(destination: &str, groups: &Groups, captures: &Captures) -> String {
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
            out.push_str(value);
            rest = &after[key.len()..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `isExternalDestination`
pub fn is_external(destination: &str) -> bool {
    destination.starts_with("http://") || destination.starts_with("https://")
}

/// `applyDestination`, for a destination on this site: sets the path and merges the query.
pub fn apply(url: &Url, destination: &str) -> Url {
    let mut out = url.clone();
    out.set_path(destination.split('?').next().unwrap_or_default());
    merge_query(&mut out, destination);
    out
}

/// `mergeDestinationQueryIntoUrl`: `searchParams.set` for each parameter of the destination.
pub fn merge_query(url: &mut Url, destination: &str) {
    // `destination.split('?')[1]`: text after a second `?` is dropped.
    let Some(search) = destination.split('?').nth(1).filter(|s| !s.is_empty()) else {
        return;
    };
    for (key, value) in form_urlencoded::parse(search.as_bytes()) {
        let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        // `set` replaces the first pair of that name in place and removes the others.
        if let Some(first) = pairs.iter().position(|(k, _)| *k == key) {
            pairs[first].1 = value.clone().into_owned();
            let mut index = 0;
            pairs.retain(|(k, _)| {
                index += 1;
                *k != key || index - 1 == first
            });
        } else {
            pairs.push((key.into_owned(), value.into_owned()));
        }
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
