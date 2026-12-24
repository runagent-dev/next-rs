//! `resolveRoutes` (`resolve-routes.ts`), without middleware and i18n.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use http::{HeaderMap, HeaderName, HeaderValue};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::conditions::{check_has, check_missing};
use crate::destination::{self, Groups, Place, is_external};
use crate::{Compiled, Resolution, Router, Target};

/// What a rule does to a URL that it matches (`matchRoute`).
struct Matched {
    destination: Option<String>,
    headers: Vec<(String, String)>,
    groups: Groups,
    /// The query that the author of a rewrite wrote in its destination.
    own_query: String,
    /// The parameters it adds that are lists. One that takes no part leaves the request's own.
    lists: Vec<String>,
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
    /// A request for RSC data hears of rewrites. Holds its search.
    rsc: Option<String>,
}

const REWRITTEN_PATH: &str = "x-nextjs-rewritten-path";
const REWRITTEN_QUERY: &str = "x-nextjs-rewritten-query";

/// The state that rules change.
struct State {
    url: Url,
    headers: HeaderMap,
    status: Option<u16>,
    lists: BTreeSet<String>,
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
            lists: std::mem::take(&mut self.lists),
        };
        Flow::Done(Box::new(state.done(change)))
    }
}

/// Adds the headers of a rule, which replace those of earlier rules. In `next start` cookies add up.
fn set_headers(headers: &mut HeaderMap, matched: &Matched, cookies_add_up: bool) {
    for (name, value) in &matched.headers {
        if cookies_add_up && name.eq_ignore_ascii_case("set-cookie") {
            if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
                headers.append(http::header::SET_COOKIE, value);
            }
        } else {
            set_header(headers, name, value);
        }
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

fn match_route(
    rule: &Compiled,
    url: &Url,
    headers: &HeaderMap,
    like_next_start: bool,
) -> Option<Matched> {
    let path = url.path();
    let groups = Groups::new(&rule.regex.find(path)?, path);
    let captures = check_has(&rule.has, url, headers)?;
    if !check_missing(&rule.missing, url, headers) {
        return None;
    }
    let fill_in = |text: &str, place| destination::replace(text, &groups, &captures, place);
    let fill = |text: &str| fill_in(text, Place::Anywhere);
    let place = if like_next_start {
        Place::Url
    } else {
        Place::Anywhere
    };
    let to = rule.route.destination.as_deref();
    let to = to.map(|to| match (&rule.route.added[..], rule.route.own_query) {
        ([], _) | (_, None) => Cow::Borrowed(to),
        (added, Some(own)) => destination::without_absent(to, own, added, &groups).into(),
    });
    let to = to.as_deref();
    let is_redirect = to.is_none() && rule.route.status.is_some_and(|s| (300..400).contains(&s));
    let written = to.and_then(|to| Some(to.split_once('?')?.1));
    let own = rule.route.own_query.unwrap_or(usize::MAX);
    let pairs: Vec<_> = written.into_iter().flat_map(|q| q.split('&')).collect();
    let (own_query, added) = pairs.split_at(own.min(pairs.len()));
    let is_added = |name: &&String| {
        let mut added = added.iter();
        added.any(|pair| {
            let first = url::form_urlencoded::parse(pair.as_bytes()).next();
            first.is_some_and(|(key, _)| key == name.as_str())
        })
    };
    Some(Matched {
        own_query: fill(&own_query.join("&")),
        lists: rule.route.lists.iter().filter(is_added).cloned().collect(),
        destination: to.map(|to| fill_in(to, place)),
        headers: rule
            .route
            .headers
            .iter()
            .flatten()
            .map(|(k, v)| {
                let is_location = is_redirect && k.eq_ignore_ascii_case("location");
                if is_location && like_next_start {
                    return (k.clone(), destination::redirect(v, &groups, &captures, url));
                }
                (fill(k), fill(v))
            })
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
            rsc: (self.like_next_start && headers.get("rsc").is_some_and(|v| v == "1"))
                .then(|| url.query().unwrap_or_default().to_owned()),
        };
        let mut state = State {
            url: url.clone(),
            headers: HeaderMap::new(),
            status: None,
            lists: BTreeSet::new(),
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
            let lists = std::mem::take(&mut state.lists);
            return state.done(|r| self.set_target(r, Target { lists, ..target }, &request));
        }
        if request.is_data {
            self.normalize_data(&mut state.url);
        }
        if let Flow::Done(resolution) = self.apply_rewrites(&self.after_files, &mut state, &request)
        {
            return *resolution;
        }
        if let Some(target) = self.dynamic(&state.url, &request, None) {
            let lists = std::mem::take(&mut state.lists);
            return state.done(|r| self.set_target(r, Target { lists, ..target }, &request));
        }
        if let Flow::Done(resolution) = self.apply_rewrites(&self.fallback, &mut state, &request) {
            return *resolution;
        }
        state.done(|_| {})
    }

    /// The page that a path names by itself, without the rules of next.config: what the render server
    /// does with a request that did not go through the router (`handleCatchallRenderRequest`), such as
    /// that of `res.revalidate()`. The base path and a trailing slash may be there or not.
    #[must_use]
    pub fn page(&self, url: &Url, headers: &HeaderMap) -> Option<Target> {
        let path = url.path();
        let own = path.strip_prefix(&self.base_path);
        let own = own.filter(|rest| rest.is_empty() || rest.starts_with('/'));
        let own = own.unwrap_or(path);
        let path = format!("{}{}", self.base_path, own.strip_suffix('/').unwrap_or(own));
        let path = if path.is_empty() { "/" } else { &path };
        let mut url = url.clone();
        url.set_path(path);
        let is_page = |name: &&String| {
            !self.prerendered.contains_key(*name) && !self.files.values().any(|file| file == *name)
        };
        if let Some(pathname) = self.pathnames.get(path).filter(is_page) {
            return Some(Target {
                pathname: pathname.clone(),
                url_pathname: path.to_owned(),
                url,
                route_matches: None,
                lists: BTreeSet::new(),
            });
        }
        let request = Request {
            headers,
            origin: url.origin(),
            is_data: false,
            rsc: None,
        };
        self.dynamic(&url, &request, None)
    }

    /// `processRoutes`
    fn apply_rules(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let Some(matched) =
                match_route(rule, &state.url, request.headers, self.like_next_start)
            else {
                continue;
            };
            set_headers(&mut state.headers, &matched, self.like_next_start);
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
                    // As `next start` does it, the location is complete.
                    if !self.like_next_start {
                        let location = destination::location_with_query(location, &state.url);
                        set_header(&mut state.headers, "location", &location);
                    }
                }
                return state.finish(|_| {});
            }
            if let Some(to) = &matched.destination
                && let Some(done) = self.rewrite(state, to, &matched, request)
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
    fn rewrite(
        &self,
        state: &mut State,
        to: &str,
        matched: &Matched,
        request: &Request<'_>,
    ) -> Option<Flow> {
        if is_external(to) {
            let url = Url::parse(to).ok();
            return Some(state.finish(|r| r.external_rewrite = url));
        }
        if self.like_next_start && destination::climbs(to) {
            return Some(state.finish(|_| {}));
        }
        let after = destination::apply(&state.url, to, self.like_next_start);
        let before = std::mem::replace(&mut state.url, after);
        state.lists.extend(matched.lists.iter().cloned());
        // The client router shows the parameters of the page, not those of the address.
        if let Some(search) = &request.rsc {
            if before.path() != state.url.path() {
                set_header(&mut state.headers, REWRITTEN_PATH, state.url.path());
            }
            if *search != matched.own_query {
                set_header(&mut state.headers, REWRITTEN_QUERY, &matched.own_query);
            }
        }
        if state.url.origin() != request.origin {
            let url = state.url.clone();
            return Some(state.finish(|r| r.external_rewrite = Some(url)));
        }
        None
    }

    /// The `afterFiles` and `fallback` loops: each rewrite is followed by a look at the outputs.
    fn apply_rewrites(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let Some(matched) =
                match_route(rule, &state.url, request.headers, self.like_next_start)
            else {
                continue;
            };
            set_headers(&mut state.headers, &matched, self.like_next_start);
            state.status = rule.route.status.or(state.status);
            let Some(to) = &matched.destination else {
                continue;
            };
            if destination::is_redirect(rule.route.status, &matched.headers) {
                return self.redirect(state, to);
            }
            if let Some(done) = self.rewrite(state, to, &matched, request) {
                return done;
            }
            if let Some(target) = self.rewritten(&state.url, request) {
                let lists = std::mem::take(&mut state.lists);
                return state.finish(|r| self.set_target(r, Target { lists, ..target }, request));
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
        let exact = self.output_named(&checked).cloned();
        let required = exact.as_deref().filter(|p| !is_template(p));
        self.dynamic(&checked, request, required).or_else(|| {
            exact.map(|pathname| Target {
                pathname,
                url_pathname: checked.path().to_owned(),
                url: checked,
                route_matches: None,
                lists: BTreeSet::new(),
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
            .filter_map(move |rule| match_route(rule, url, request.headers, self.like_next_start))
    }

    /// `checkDynamicRoutes`, and the last look at dynamic routes in `resolveRoutes`.
    fn dynamic(&self, url: &Url, request: &Request<'_>, required: Option<&str>) -> Option<Target> {
        if self.like_next_start {
            return self.dynamic_or_prerendered(url, request, required);
        }
        self.dynamic_matches(url, request).find_map(|matched| {
            let pathname = destination_path(&matched, url).to_owned();
            (self.pathnames.contains(&pathname) && required.is_none_or(|r| r == pathname))
                .then(|| target(url, &matched, pathname))
        })
    }

    /// The same, with the prerender for this path when the first route that matches has one.
    fn dynamic_or_prerendered(
        &self,
        url: &Url,
        request: &Request<'_>,
        required: Option<&str>,
    ) -> Option<Target> {
        let path = url.path();
        let known = as_the_build_names(path.strip_suffix('/').unwrap_or(path))
            .and_then(|name| self.prerendered.get_key_value(&name));
        self.dynamic_routes.iter().find_map(|rule| {
            rule.regex.find(path)?;
            let to = rule.route.destination.as_deref().unwrap_or(path);
            let route = to.split('?').next().unwrap_or_default();
            if !self.pathnames.contains(route) || required.is_some_and(|r| r != route) {
                return None;
            }
            if let Some((name, _)) = known.filter(|(_, of)| *of == route) {
                // The build gives a route that has no other paths a condition. It is not about this one.
                return Some(Target {
                    pathname: name.clone(),
                    url_pathname: path.to_owned(),
                    url: url.clone(),
                    route_matches: None,
                    lists: BTreeSet::new(),
                });
            }
            let matched = match_route(rule, url, request.headers, true)?;
            Some(target(url, &matched, route.to_owned()))
        })
    }

    /// The output that the path of a request names.
    fn output_named(&self, url: &Url) -> Option<&String> {
        let path = url.path();
        let exact = self.pathnames.get(path);
        if !self.like_next_start {
            return exact;
        }
        let name = path.strip_suffix('/').unwrap_or(path);
        exact
            .filter(|_| !self.prerendered.contains_key(name))
            .or_else(|| self.file(path))
    }

    /// `getItem` for files. It knows a file by its encoded name, and looks for the path as it is,
    /// decoded and encoded.
    fn file(&self, path: &str) -> Option<&String> {
        let decode = |text: &str| {
            let text = percent_decode_str(text).decode_utf8().ok();
            text.map(Cow::into_owned)
        };
        path.strip_prefix(&self.base_path)?;
        let decoded = decode(path)?;
        let twice = decode(&decoded);
        let candidates = [Some(&decoded), twice.as_ref()].into_iter().flatten();
        candidates.into_iter().find_map(|plain| {
            let pathname = self.files.get(plain)?;
            let encoded = encode_uri_path(plain);
            (path == encoded || decoded == encoded || path == plain).then_some(pathname)
        })
    }

    /// The URL names an output. A dynamic route that leads to the same output adds its matches.
    fn exact(&self, state: &State, request: &Request<'_>) -> Option<Target> {
        let url = &state.url;
        let exact = self.output_named(url)?;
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
            lists: BTreeSet::new(),
        }))
    }

    /// Sets the target and the headers of `onMatch` rules (`applyOnMatchHeaders`).
    fn set_target(&self, resolution: &mut Resolution, target: Target, request: &Request<'_>) {
        for rule in &self.on_match {
            if let Some(matched) =
                match_route(rule, &target.url, request.headers, self.like_next_start)
            {
                set_headers(&mut resolution.headers, &matched, self.like_next_start);
            }
        }
        resolution.target = Some(target);
    }
}

/// `encodeURIPath` (`shared/lib/encode-uri-path.ts`)
fn encode_uri_path(path: &str) -> String {
    /// What `encodeURIComponent` leaves as it is, and the slash.
    const KEEP: &AsciiSet = &destination::COMPONENT.remove(b'/');
    utf8_percent_encode(path, KEEP).to_string()
}

/// The path as the build names a prerender (`escapePathDelimiters(segment, true)`). `None` when it is
/// not UTF-8.
fn as_the_build_names(path: &str) -> Option<String> {
    let mut named = String::with_capacity(path.len());
    for (i, segment) in path.split('/').enumerate() {
        if i > 0 {
            named.push('/');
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
    }
    Some(named)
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
        lists: BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{as_the_build_names, is_template};

    /// The names are from `escapePathDelimiters(value, true)` of Node.
    #[test]
    fn rte_1_a_path_as_the_build_names_it() {
        for (path, named) in [
            ("/a/caf%C3%A9", "/a/café"),
            ("/a%20b", "/a b"),
            ("/a%2fb", "/a%2Fb"),
            ("/a%252fb", "/a%252fb"),
            ("/100%25", "/100%"),
            ("/%5Bx%5D", "/[x]"),
        ] {
            assert_eq!(as_the_build_names(path).as_deref(), Some(named), "{path}");
        }
        assert_eq!(as_the_build_names("/%ff"), None);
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
