//! `resolveRoutes` (`resolve-routes.ts`), without middleware and i18n.

use std::collections::BTreeMap;

use http::{HeaderMap, HeaderName, HeaderValue};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::conditions::{check_has, check_missing};
use crate::destination::{self, Groups, is_external};
use crate::{Compiled, Resolution, Router, Target};

/// What a rule does to a URL that it matches (`matchRoute`).
struct Matched {
    destination: Option<String>,
    headers: Vec<(String, String)>,
    groups: Groups,
}

/// How a list of rules ends (`processRoutes`).
enum Flow {
    Continue,
    /// A redirect, an external rewrite or a rule that ends routing.
    Done(Box<Resolution>),
}

struct Request<'a> {
    headers: &'a HeaderMap,
    origin: url::Origin,
    is_data: bool,
}

/// The state that rules change.
struct State {
    url: Url,
    headers: HeaderMap,
    status: Option<u16>,
}

impl State {
    fn done(self, change: impl FnOnce(&mut Resolution)) -> Resolution {
        let mut out = Resolution {
            status: self.status,
            headers: self.headers,
            ..Resolution::default()
        };
        change(&mut out);
        out
    }

    /// Routing ends here; the state is not used again.
    fn finish(&mut self, change: impl FnOnce(&mut Resolution)) -> Flow {
        let state = State {
            url: self.url.clone(),
            headers: std::mem::take(&mut self.headers),
            status: self.status,
        };
        Flow::Done(Box::new(state.done(change)))
    }
}

fn set_header(headers: &mut HeaderMap, name: &str, value: &str) {
    // A name or value that HTTP cannot carry throws in JavaScript; there is nothing to send.
    if let (Ok(name), Ok(value)) = (
        name.parse::<HeaderName>(),
        HeaderValue::from_bytes(value.as_bytes()),
    ) {
        headers.insert(name, value);
    }
}

fn match_route(rule: &Compiled, url: &Url, headers: &HeaderMap) -> Option<Matched> {
    let path = url.path();
    let groups = Groups::new(&rule.regex.find(path)?, path);
    let captures = check_has(&rule.has, url, headers)?;
    if !check_missing(&rule.missing, url, headers) {
        return None;
    }
    let fill = |text: &str| destination::replace(text, &groups, &captures);
    Some(Matched {
        destination: rule.route.destination.as_deref().map(fill),
        headers: rule
            .route
            .headers
            .iter()
            .flatten()
            .map(|(k, v)| (fill(k), fill(v)))
            .collect(),
        groups,
    })
}

/// `isDynamicTemplatePathname`: `/\[[^/]+?\]/`
fn is_template(pathname: &str) -> bool {
    pathname.split('/').any(|segment| {
        segment.find('[').is_some_and(|open| {
            segment[open + 1..]
                .char_indices()
                .any(|(i, c)| i > 0 && c == ']')
        })
    })
}

impl Router {
    /// What the request for `url` resolves to. `headers` are the request's.
    #[must_use]
    pub fn resolve(&self, url: &Url, headers: &HeaderMap) -> Resolution {
        let request = Request {
            headers,
            origin: url.origin(),
            is_data: self.is_data_url(url),
        };
        let mut state = State {
            url: url.clone(),
            headers: HeaderMap::new(),
            status: None,
        };
        if request.is_data {
            self.normalize_data(&mut state.url);
        }
        for rules in [&self.before_middleware, &self.before_files] {
            if let Flow::Done(resolution) = self.apply_rules(rules, &mut state, &request) {
                return *resolution;
            }
        }
        if request.is_data {
            self.denormalize_data(&mut state.url);
        }
        if let Some(target) = self.exact(&state, &request) {
            return state.done(|r| self.set_target(r, target, &request));
        }
        if request.is_data {
            self.normalize_data(&mut state.url);
        }
        if let Flow::Done(resolution) = self.apply_rewrites(&self.after_files, &mut state, &request)
        {
            return *resolution;
        }
        if let Some(target) = self.dynamic(&state.url, &request, None) {
            return state.done(|r| self.set_target(r, target, &request));
        }
        if let Flow::Done(resolution) = self.apply_rewrites(&self.fallback, &mut state, &request) {
            return *resolution;
        }
        state.done(|_| {})
    }

    /// `processRoutes`
    fn apply_rules(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let Some(matched) = match_route(rule, &state.url, request.headers) else {
                continue;
            };
            for (name, value) in &matched.headers {
                set_header(&mut state.headers, name, value);
            }
            state.status = rule.route.status.or(state.status);
            if destination::is_redirect(rule.route.status, &matched.headers) {
                if let Some(to) = &matched.destination {
                    return self.redirect(state, to);
                }
                let location = matched
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"));
                if let Some((_, location)) = location.filter(|(_, v)| !v.is_empty()) {
                    let location = destination::location_with_query(location, &state.url);
                    set_header(&mut state.headers, "location", &location);
                }
                return state.finish(|_| {});
            }
            if let Some(to) = &matched.destination
                && let Some(done) = self.rewrite(state, to, request)
            {
                return done;
            }
        }
        Flow::Continue
    }

    fn redirect(&self, state: &mut State, to: &str) -> Flow {
        let url = if is_external(to) {
            Url::parse(to).ok()
        } else {
            Some(destination::apply(&state.url, to, self.like_next_start))
        };
        let status = state.status.unwrap_or(307);
        state.finish(|r| r.redirect = url.map(|url| (url, status)))
    }

    /// Rewrites the URL. Returns the end of routing when the destination is another site.
    fn rewrite(&self, state: &mut State, to: &str, request: &Request<'_>) -> Option<Flow> {
        if is_external(to) {
            let url = Url::parse(to).ok();
            return Some(state.finish(|r| r.external_rewrite = url));
        }
        state.url = destination::apply(&state.url, to, self.like_next_start);
        if state.url.origin() != request.origin {
            let url = state.url.clone();
            return Some(state.finish(|r| r.external_rewrite = Some(url)));
        }
        None
    }

    /// The `afterFiles` and `fallback` loops: each rewrite is followed by a look at the outputs.
    fn apply_rewrites(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let Some(matched) = match_route(rule, &state.url, request.headers) else {
                continue;
            };
            for (name, value) in &matched.headers {
                set_header(&mut state.headers, name, value);
            }
            state.status = rule.route.status.or(state.status);
            let Some(to) = &matched.destination else {
                continue;
            };
            if destination::is_redirect(rule.route.status, &matched.headers) {
                return self.redirect(state, to);
            }
            if let Some(done) = self.rewrite(state, to, request) {
                return done;
            }
            if let Some(target) = self.rewritten(&state.url, request) {
                return state.finish(|r| self.set_target(r, target, request));
            }
        }
        Flow::Continue
    }

    /// `resolveRewrittenPathname`
    fn rewritten(&self, url: &Url, request: &Request<'_>) -> Option<Target> {
        let mut checked = url.clone();
        if request.is_data {
            self.denormalize_data(&mut checked);
        }
        let exact = self.output_named(checked.path()).cloned();
        let required = exact.as_deref().filter(|p| !is_template(p));
        self.dynamic(&checked, request, required).or_else(|| {
            exact.map(|pathname| Target {
                pathname,
                url_pathname: checked.path().to_owned(),
                url: checked,
                route_matches: None,
            })
        })
    }

    /// The dynamic rules that match, each with its destination and groups.
    fn dynamic_matches<'a>(
        &'a self,
        url: &'a Url,
        request: &'a Request<'_>,
    ) -> impl Iterator<Item = Matched> + 'a {
        self.dynamic_routes
            .iter()
            .filter_map(move |rule| match_route(rule, url, request.headers))
    }

    /// `checkDynamicRoutes`, and the last look at dynamic routes in `resolveRoutes`.
    fn dynamic(&self, url: &Url, request: &Request<'_>, required: Option<&str>) -> Option<Target> {
        self.dynamic_matches(url, request).find_map(|matched| {
            let pathname = destination_path(&matched, url).to_owned();
            (self.pathnames.contains(&pathname) && required.is_none_or(|r| r == pathname))
                .then(|| target(url, &matched, pathname))
        })
    }

    /// The output that a path of a request names.
    fn output_named(&self, path: &str) -> Option<&String> {
        let exact = self.pathnames.get(path);
        if exact.is_some() || !self.like_next_start {
            return exact;
        }
        let (named, encoded) = other_encodings(path)?;
        // The name of a dynamic route is not a path that a request can ask for.
        let is_path = |name: &&String| !is_template(name);
        let find = |name: &str| self.pathnames.get(name).filter(is_path);
        find(&named).or_else(|| find(&encoded))
    }

    /// The URL names an output. A dynamic route that leads to the same output adds its matches.
    fn exact(&self, state: &State, request: &Request<'_>) -> Option<Target> {
        let url = &state.url;
        let exact = self.output_named(url.path())?;
        let from_dynamic = self.dynamic_matches(url, request).find_map(|matched| {
            let pathname = destination_path(&matched, url).to_owned();
            if self.pathnames.contains(&pathname) {
                (pathname == *exact || is_template(exact)).then(|| target(url, &matched, pathname))
            } else {
                // A concrete destination that is no output: keep the matches for this pathname.
                (!is_template(&pathname)).then(|| target(url, &matched, exact.clone()))
            }
        });
        Some(from_dynamic.unwrap_or_else(|| Target {
            pathname: exact.clone(),
            url_pathname: url.path().to_owned(),
            url: url.clone(),
            route_matches: None,
        }))
    }

    /// Sets the target and the headers of `onMatch` rules (`applyOnMatchHeaders`).
    fn set_target(&self, resolution: &mut Resolution, target: Target, request: &Request<'_>) {
        for rule in &self.on_match {
            if let Some(matched) = match_route(rule, &target.url, request.headers) {
                for (name, value) in &matched.headers {
                    set_header(&mut resolution.headers, name, value);
                }
            }
        }
        resolution.target = Some(target);
    }
}

/// The same path as the build names a prerender (`escapePathDelimiters(segment, true)`), and as the
/// adapter names a public file. `None` when the path is not UTF-8.
fn other_encodings(path: &str) -> Option<(String, String)> {
    /// What `encodeURI` leaves as it is, without `?` and `#`.
    const ENCODE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b';')
        .remove(b',')
        .remove(b'/')
        .remove(b':')
        .remove(b'@')
        .remove(b'&')
        .remove(b'=')
        .remove(b'+')
        .remove(b'$')
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    let mut named = String::with_capacity(path.len());
    let mut encoded = String::with_capacity(path.len());
    for (i, segment) in path.split('/').enumerate() {
        if i > 0 {
            named.push('/');
            encoded.push('/');
        }
        let segment = percent_decode_str(segment).decode_utf8().ok()?;
        for (at, c) in segment.char_indices() {
            let escaped = matches!(c, '/' | '?' | '#' | '\\')
                || (c == '%'
                    && segment.get(at + 1..at + 3).is_some_and(|hex| {
                        ["2f", "23", "3f", "5c"]
                            .iter()
                            .any(|code| hex.eq_ignore_ascii_case(code))
                    }));
            if escaped {
                named.extend(utf8_percent_encode(
                    c.encode_utf8(&mut [0; 4]),
                    NON_ALPHANUMERIC,
                ));
            } else {
                named.push(c);
            }
        }
        // A `/` that was encoded does not separate segments.
        encoded.push_str(
            &utf8_percent_encode(&segment, ENCODE)
                .to_string()
                .replace('/', "%2F"),
        );
    }
    Some((named, encoded))
}

fn destination_path<'a>(matched: &'a Matched, url: &'a Url) -> &'a str {
    match &matched.destination {
        Some(to) => to.split('?').next().unwrap_or_default(),
        None => url.path(),
    }
}

fn target(url: &Url, matched: &Matched, pathname: String) -> Target {
    let mut resolved = url.clone();
    if let Some(to) = &matched.destination {
        destination::merge_query(&mut resolved, to, false);
    }
    let numbered = matched.groups.numbered.iter().zip(1..);
    let numbered = numbered.filter_map(|(g, n)| Some((n.to_string(), g.clone()?)));
    let named = matched.groups.named.iter();
    let named = named.filter_map(|(k, g)| Some((k.clone(), g.clone()?)));
    Target {
        pathname,
        url_pathname: url.path().to_owned(),
        url: resolved,
        route_matches: Some(numbered.chain(named).collect::<BTreeMap<_, _>>()),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_template, other_encodings};

    /// The names are from `escapePathDelimiters(value, true)` and `encodeURI` of Node.
    #[test]
    fn rte_1_other_encodings_of_a_path() {
        for (path, named, encoded) in [
            ("/a/caf%C3%A9", "/a/café", "/a/caf%C3%A9"),
            ("/a%20b", "/a b", "/a%20b"),
            ("/a%2fb", "/a%2Fb", "/a%2Fb"),
            ("/a%252fb", "/a%252fb", "/a%252fb"),
            ("/100%25", "/100%", "/100%25"),
            ("/%5Bx%5D", "/[x]", "/%5Bx%5D"),
            ("/[x].txt", "/[x].txt", "/%5Bx%5D.txt"),
        ] {
            let expected = Some((named.to_owned(), encoded.to_owned()));
            assert_eq!(other_encodings(path), expected, "{path}");
        }
        assert_eq!(other_encodings("/%ff"), None);
    }

    #[test]
    fn rte_1_template_pathnames_need_a_name_in_brackets() {
        for yes in ["/a/[b]", "/[...c]", "/[[...d]]", "/x[y]z"] {
            assert!(is_template(yes), "{yes}");
        }
        for no in ["/", "/a", "/[]", "/[a/b]", "/a]b["] {
            assert!(!is_template(no), "{no}");
        }
    }
}
