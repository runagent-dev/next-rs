//! Destinations of rewrites and redirects (`destination.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, utf8_percent_encode};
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

    /// Whether a placeholder name means a group that did not take part.
    pub fn is_absent(&self, key: &str) -> bool {
        let number = key.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let numbered = number.and_then(|i| self.numbered.get(i));
        numbered.or_else(|| self.named.get(key)) == Some(&None)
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
    /// Into the path of a redirect.
    Path,
    /// Into the host: nothing in the value can end it.
    Host,
}

/// What would end the path that a value goes into. The value of a condition is plain text.
const IN_PATH: &AsciiSet = &CONTROLS.add(b'?').add(b'\\');
/// The same for a redirect. A `#` begins the hash there, and `\` is a slash.
const IN_REDIRECT: &AsciiSet = &CONTROLS.add(b'?');
/// What a redirect cannot send as it is in its query.
const IN_LOCATION: &AsciiSet = &CONTROLS.add(b'#');
/// `encodeURIComponent`
pub const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');
/// What would end the parameter or change in it: the page gets the value as the path has it.
const IN_QUERY: &AsciiSet = &CONTROLS.add(b'&').add(b'+').add(b'#').add(b'%').add(b'?');

/// What a rule found in a request. A request can have thousands of values, so this is made once for a rule.
pub struct Found<'a> {
    pub groups: &'a Groups,
    pub captures: &'a Captures,
    /// The length of the longest name.
    longest: usize,
}

impl<'a> Found<'a> {
    pub fn new(groups: &'a Groups, captures: &'a Captures) -> Self {
        let names = captures.keys().chain(groups.named.keys());
        let number = groups.numbered.len().to_string().len();
        Self {
            groups,
            captures,
            longest: names.map(String::len).fold(number, usize::max),
        }
    }

    fn is_name(&self, key: &str) -> bool {
        // `$01` is not `$1`.
        let is_number = key.starts_with(|c: char| ('1'..='9').contains(&c));
        self.captures.contains_key(key)
            || self.groups.named.contains_key(key)
            || (is_number && self.groups.has(key))
    }

    /// The name that `text` begins with. The longest wins; `$1` does not match in `$12`.
    fn name_in<'t>(&self, text: &'t str) -> Option<&'t str> {
        let lengths = (0..=self.longest.min(text.len())).rev();
        let mut names = lengths.filter_map(|length| text.split_at_checked(length));
        names.find_map(|(key, tail)| {
            let is_number = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
            let is_cut = is_number && tail.starts_with(|c: char| c.is_ascii_digit());
            (!is_cut && self.is_name(key)).then_some(key)
        })
    }
}

/// `replaceDestination`: fills `$1` and `$name` in one pass, so that captured text such as `$2` is
/// never filled again.
pub fn replace(destination: &str, found: &Found<'_>, place: Place) -> String {
    let Found {
        groups, captures, ..
    } = *found;
    let mut out = String::with_capacity(destination.len());
    let mut rest = destination;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let key = found.name_in(after);
        if let Some((key, value)) = key.and_then(|k| Some((k, groups.get(k, captures)?))) {
            // The question mark of the destination itself: that of a value is encoded.
            let in_query = out.contains('?');
            // `compile` of path-to-regexp: what stands before a parameter that is absent goes with it.
            if matches!(place, Place::Url | Place::Path) && !in_query && groups.is_absent(key) {
                let end = out.strip_suffix(['/', '.']).map_or(out.len(), str::len);
                out.truncate(end);
            }
            let encode = match (place, in_query, groups.has(key)) {
                (Place::Host, ..) => Some(COMPONENT),
                (Place::Path, _, false) => Some(IN_REDIRECT),
                (Place::Anywhere | Place::Path, ..) | (Place::Url, false, true) => None,
                (Place::Url, false, false) => Some(IN_PATH),
                (Place::Url, true, _) => Some(IN_QUERY),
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

/// The destination without the parameters that the build added for groups of the source that did not
/// take part, such as `:a?`, or for a condition that found nothing under that name (`host`, when its value
/// has names of its own): then the request keeps its own parameter of that name
/// (`regexpToFunction` leaves them out).
pub fn without_absent(
    destination: &str,
    own_query: usize,
    added: &[String],
    found: &Found<'_>,
) -> String {
    let Found {
        groups, captures, ..
    } = *found;
    let Some((path, query)) = destination.split_once('?') else {
        return destination.to_owned();
    };
    let is_absent = |pair: &str| {
        let mut parsed = form_urlencoded::parse(pair.as_bytes());
        parsed.next().is_some_and(|(name, value)| {
            added.iter().any(|a| *a == name)
                && value
                    .strip_prefix('$')
                    .is_some_and(|key| groups.is_absent(key) || groups.get(key, captures).is_none())
        })
    };
    let kept = query.split('&').enumerate();
    let kept = kept.filter(|(i, pair)| *i < own_query || !is_absent(pair));
    // A condition gives all values of a parameter that the client repeats (`matchHas`).
    let each = |(i, pair): (usize, &str)| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = value
            .strip_prefix("%24")
            .or_else(|| value.strip_prefix('$'));
        let of = |n: usize| key.map(|key| format!("{key}.{n}"));
        let of = |n: usize| of(n).filter(|key| i >= own_query && captures.contains_key(key));
        let mut all: Vec<_> = (0..)
            .map_while(of)
            .map(|key| format!("{name}=${key}"))
            .collect();
        if all.is_empty() {
            all.push(pair.to_owned());
        }
        all
    };
    let kept: Vec<_> = kept.flat_map(each).collect();
    if kept.is_empty() {
        return path.to_owned();
    }
    format!("{path}?{}", kept.join("&"))
}

/// The address that a rule applies to.
#[derive(Clone, Copy)]
pub struct Address<'a> {
    /// The address after the rewrites so far.
    pub url: &'a Url,
    /// The query that the client sent.
    pub first: &'a [(String, String)],
    /// The parameters that an earlier rewrite added as lists (`:path*`).
    pub lists: &'a BTreeSet<String>,
}

/// Where a redirect of next.config goes (`prepareDestination`, `stringifyQuery` and `url.format`, as
/// `resolve-routes.ts` and `router-server.ts` use them). A value cannot change the host.
pub fn redirect(template: &str, found: &Found<'_>, request: Address<'_>) -> String {
    prepare(template, found, request, &[], without_repeated_slashes)
}

/// The same for a rewrite to another server. It keeps repeated slashes. Of `lists`, which are parameters such
/// as `:path*`, each segment is a value.
pub fn external(
    template: &str,
    found: &Found<'_>,
    request: Address<'_>,
    lists: &[String],
) -> String {
    prepare(template, found, request, lists, str::to_owned)
}

fn prepare(
    template: &str,
    found: &Found<'_>,
    request: Address<'_>,
    lists: &[String],
    change_path: impl Fn(&str) -> String,
) -> String {
    let fill = |text: &str, place| replace(text, found, place);
    let (head, hash) = split(template, '#');
    let (head, own) = split(head, '?');
    let site = if is_external(head) {
        let host = head.find("://").map_or(0, |at| at + 3);
        head[host..].find('/').map_or(head.len(), |at| host + at)
    } else {
        0
    };
    let (site, path) = head.split_at(site);
    let path = if path.is_empty() { "/" } else { path };
    let filled = fill(&format!("{path}#{}", hash.unwrap_or_default()), Place::Path);
    let mut parts = filled.split('#');
    // next.config can have letters that a header cannot.
    let ascii = |text: &str| utf8_percent_encode(text, CONTROLS).to_string();
    let path = change_path(parts.next().unwrap_or_default());
    // Without a site, an empty address would be the one of the request.
    let is_home = path.is_empty() && site.is_empty();
    let path = if is_home { "/".into() } else { ascii(&path) };
    let hash = parts.next().filter(|h| !h.is_empty()).map(ascii);

    // The address after the rewrites so far, and the query that the client sent.
    let Address {
        url,
        first,
        lists: earlier,
    } = request;
    let mut query = Query::of(url);
    for (_, values) in query.0.iter_mut().filter(|(key, _)| earlier.contains(key)) {
        *values = values
            .iter()
            .flat_map(|v| v.split('/'))
            .map(str::to_owned)
            .collect();
    }
    let mut own_keys = BTreeSet::new();
    for (key, value) in form_urlencoded::parse(own.unwrap_or_default().as_bytes()) {
        let value = fill(&value, Place::Anywhere);
        let filled: Vec<_> = if lists.iter().any(|list| *list == key) {
            value.split('/').map(str::to_owned).collect()
        } else {
            vec![value]
        };
        let values = query.values(&key);
        if own_keys.insert(key) {
            values.clear();
        }
        values.extend(filled);
    }
    let query = stringify(&query, first);
    let mut out = fill(site, Place::Host) + &path;
    if !query.is_empty() {
        out.push('?');
        out.push_str(&query);
    }
    if let Some(hash) = hash {
        out.push('#');
        out.push_str(&hash);
    }
    out
}

/// The query as `url.parse` gives it: the values of one name are together. With the place of each name.
#[derive(Default)]
struct Query(Vec<(String, Vec<String>)>, HashMap<String, usize>);

impl Query {
    fn of(url: &Url) -> Self {
        let mut query = Self::default();
        for (key, value) in url.query_pairs() {
            query.values(&key).push(value.into_owned());
        }
        query
    }

    /// The values of a name, which gets a place when it has none.
    fn values(&mut self, key: &str) -> &mut Vec<String> {
        let Self(pairs, places) = self;
        let at = places.get(key).copied().unwrap_or_else(|| {
            places.insert(key.to_owned(), pairs.len());
            pairs.push((key.to_owned(), vec![]));
            pairs.len() - 1
        });
        &mut pairs[at].1
    }
}

/// `stringifyQuery` (`server/server-route-utils.ts`). Only what the request had (`before`) is encoded
/// again: the other values are parts of its path, which are encoded, or text of next.config.
fn stringify(query: &Query, before: &[(String, String)]) -> String {
    let known: HashSet<&str> = before.iter().flat_map(|(k, v)| [&**k, &**v]).collect();
    let encode = |text: &str| {
        let set = if known.contains(text) {
            COMPONENT
        } else {
            IN_LOCATION
        };
        utf8_percent_encode(text, set).to_string()
    };
    let pairs: Vec<_> = query
        .0
        .iter()
        .flat_map(|(key, values)| values.iter().map(move |value| (key, value)))
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect();
    pairs.join("&")
}

/// The query of an address that middleware rewrote `request` to, as another server gets it
/// (`proxyRequest` in `server/lib/router-utils/proxy-request.ts`).
pub fn encode_query(to: &mut Url, request: &Url) {
    let before: Vec<(String, String)> = request.query_pairs().into_owned().collect();
    let query = stringify(&Query::of(to), &before);
    to.set_query(Some(query.as_str()).filter(|q| !q.is_empty()));
}

fn split(text: &str, at: char) -> (&str, Option<&str>) {
    text.split_once(at)
        .map_or((text, None), |(head, tail)| (head, Some(tail)))
}

/// `normalizeRepeatedSlashes` (`shared/lib/utils.ts`), for a path.
#[must_use]
pub fn without_repeated_slashes(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let c = if c == '\\' { '/' } else { c };
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use regress::Regex;

    /// The locations are those of `next start` for a rule with this source and destination.
    #[test]
    fn rte_1_a_redirect_stays_on_its_site_and_encodes_once() {
        for (source, to, request, captured, location) in [
            ("/en(.*)", "/$1", "/en/evil.com", "", "/evil.com"),
            ("/login", "/$v", "/login?a=1", "/evil.com", "/evil.com?a=1"),
            ("/login", "/$v", "/login", "\\evil.com", "/evil.com"),
            (
                "/t",
                "https://$v.a.com/",
                "/t",
                "b.com/",
                "https://b.com%2F.a.com/",
            ),
            ("/t", "https://a.com?b=1", "/t", "", "https://a.com/?b=1"),
            ("/s/(.*)", "/f?q=$1", "/s/a%20b", "", "/f?q=a%20b"),
            (
                "/s/(.*)",
                "/f?q=$1",
                "/s/c%C3%A9?x=a%20b",
                "",
                "/f?x=a%20b&q=c%C3%A9",
            ),
            ("/s/(.*)", "/f?q=$1", "/s/1?q=2&r", "", "/f?q=1&r="),
            ("/s/(.*)", "/f?q=1#$1", "/s/x", "", "/f?q=1#x"),
            ("/s", "/f?q=$v", "/s?n=a%23b", "a#b", "/f?n=a%23b&q=a%23b"),
        ] {
            let url = Url::parse(&format!("http://app.test{request}")).expect("url");
            let regex = Regex::new(&format!("^{source}$")).expect("pattern");
            let groups = Groups::new(&regex.find(url.path()).expect("match"), url.path());
            let captures = Captures::from([("v".to_owned(), captured.to_owned())]);
            let first: Vec<_> = url.query_pairs().into_owned().collect();
            let address = Address {
                url: &url,
                first: &first,
                lists: &BTreeSet::new(),
            };
            assert_eq!(
                redirect(to, &Found::new(&groups, &captures), address),
                location,
                "{to} {request}"
            );
        }
    }
}
