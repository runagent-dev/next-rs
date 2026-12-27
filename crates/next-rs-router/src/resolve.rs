//! `resolveRoutes` (`resolve-routes.ts`). What it does with locales is in `locale.rs`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use http::header::COOKIE;
use http::{HeaderMap, HeaderName, HeaderValue};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::conditions::{NONE, Sent, check_has, check_missing};
use crate::destination::{self, Address, Found, Groups, Place, is_external};
use crate::locale::Asked;
use crate::{Compiled, Paused, Resolution, Router, Step, Target};

/// What a rule does to a URL that it matches (`matchRoute`).
struct Matched {
    destination: Option<String>,
    headers: Vec<(String, String)>,
    groups: Groups,
    /// The query that the author of a rewrite wrote in its destination.
    own_query: String,
    /// The parameters it adds that are lists. One that takes no part leaves the request's own.
    lists: Vec<String>,
    /// The locale that a rewrite for all locales passes on.
    kept_locale: Option<String>,
    /// A parameter has several values, and the rule a place for one.
    is_refused: bool,
}

/// How a list of rules ends (`processRoutes`).
enum Flow {
    Continue,
    /// A redirect, an external rewrite or a rule that ends routing.
    Done(Box<Resolution>),
}

pub(crate) struct Request<'a> {
    pub headers: &'a HeaderMap,
    pub about: About,
}

/// What stays the same while middleware changes the headers.
#[derive(Debug)]
pub(crate) struct About {
    pub origin: url::Origin,
    pub is_data: bool,
    /// Only the header `cookie`, as the client sent it.
    pub cookies: HeaderMap,
    /// `initQuery`: the query before any rewrite.
    pub first_query: Vec<(String, String)>,
    /// A request for RSC data hears of rewrites. Holds its search.
    pub rsc: Option<String>,
    /// Middleware rewrote the query, and its answer to that wins.
    pub keeps_query: bool,
    /// The client asks for data that this build does not have (`is_other_data`).
    pub is_other_data: bool,
}

pub const REWRITTEN_PATH: &str = "x-nextjs-rewritten-path";
pub const REWRITTEN_QUERY: &str = "x-nextjs-rewritten-query";

/// The state that rules change.
#[derive(Debug)]
pub(crate) struct State {
    pub url: Url,
    pub headers: HeaderMap,
    status: Option<u16>,
    lists: BTreeSet<String>,
    pub locale: Option<Asked>,
    /// A rewrite of next.config led here (`didRewrite`).
    is_rewritten: bool,
    /// What the rewrites of next.config told the client router, without what middleware told it.
    told: HeaderMap,
}

impl State {
    /// Tells the client router of a rewrite of next.config.
    fn tell(&mut self, name: &str, value: &str) {
        set_header(&mut self.headers, name, value);
        set_header(&mut self.told, name, value);
    }

    fn done(self, change: impl FnOnce(&mut Resolution)) -> Resolution {
        let mut out = Resolution {
            status: self.status,
            headers: self.headers,
            locale: self.locale.map(|asked| asked.locale),
            ..Resolution::default()
        };
        change(&mut out);
        out
    }

    /// Routing ends here; the state is not used again.
    fn take(&mut self) -> Self {
        State {
            url: self.url.clone(),
            headers: std::mem::take(&mut self.headers),
            status: self.status,
            lists: std::mem::take(&mut self.lists),
            locale: self.locale.clone(),
            is_rewritten: self.is_rewritten,
            told: HeaderMap::new(),
        }
    }

    fn finish(&mut self, change: impl FnOnce(&mut Resolution)) -> Flow {
        Flow::Done(Box::new(self.take().done(change)))
    }
}

/// Adds the headers of a rule, which replace those of earlier rules. In `next start` cookies add up.
fn set_headers(headers: &mut HeaderMap, matched: &Matched, like_next_start: bool) {
    for (name, value) in &matched.headers {
        if like_next_start && name.eq_ignore_ascii_case("set-cookie") {
            if let Some(value) = as_node_sends(value) {
                headers.append(http::header::SET_COOKIE, value);
            }
        } else if like_next_start && !name.eq_ignore_ascii_case("location") {
            if let (Ok(name), Some(value)) = (name.parse::<HeaderName>(), as_node_sends(value)) {
                headers.insert(name, value);
            }
        } else {
            set_header(headers, name, value);
        }
    }
}

/// Node sends each character as one byte (Latin-1). It throws for others.
fn as_node_sends(value: &str) -> Option<HeaderValue> {
    let bytes: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(c).ok()).collect();
    HeaderValue::from_bytes(&bytes?).ok()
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

fn only_cookies(headers: &HeaderMap) -> HeaderMap {
    let cookies = headers.get_all(COOKIE).iter();
    cookies.map(|value| (COOKIE, value.clone())).collect()
}

fn match_route(
    rule: &Compiled,
    url: &Url,
    earlier: &BTreeSet<String>,
    request: &Request<'_>,
    like_next_start: bool,
) -> Option<Matched> {
    let sent = Sent {
        headers: request.headers,
        cookies: &request.about.cookies,
        lists: earlier,
    };
    let address = Address {
        url,
        first: &request.about.first_query,
        lists: earlier,
    };
    let path = url.path();
    let groups = Groups::new(&rule.regex.find(path)?, path);
    let captures = check_has(&rule.has, url, sent)?;
    if !check_missing(&rule.missing, url, sent) {
        return None;
    }
    let found = Found::new(&groups, &captures);
    let fill_in = |text: &str, place| destination::replace(text, &found, place);
    let fill = |text: &str| fill_in(text, Place::Anywhere);
    let place = if like_next_start {
        Place::Url
    } else {
        Place::Anywhere
    };
    let more = rule.route.when_absent.as_ref();
    let more = more.filter(|more| more.groups.iter().all(|group| groups.is_absent(group)));
    let (added, lists) = more.map_or((&rule.route.added, &rule.route.lists), |more| {
        (&more.added, &more.lists)
    });
    let to = rule.route.destination.as_deref().map(|to| match more {
        Some(more) => {
            let mark = if to.contains('?') { '&' } else { '?' };
            format!("{to}{mark}{}", more.query).into()
        }
        None => Cow::Borrowed(to),
    });
    let to = to.as_deref();
    let to = to.map(|to| match (&added[..], rule.route.own_query) {
        ([], _) | (_, None) => Cow::Borrowed(to),
        (added, Some(own)) => destination::without_absent(to, own, added, &found).into(),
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
    let lists: Vec<String> = lists.iter().filter(is_added).cloned().collect();
    let kept_locale = groups.numbered.first().cloned().flatten();
    // Only a repeated parameter has a `.0`.
    let cookies = rule.route.cookies.iter();
    let cookies = cookies.map(|value| ("set-cookie".to_owned(), fill(value)));
    let is_refused = rule
        .route
        .single
        .iter()
        .any(|name| captures.contains_key(&format!("{name}.0")));
    Some(Matched {
        is_refused,
        kept_locale: kept_locale.filter(|_| rule.route.keeps_locale),
        own_query: fill(&own_query.join("&")),
        destination: to.map(|to| {
            if like_next_start && is_external(to) {
                destination::external(to, &found, address, &lists)
            } else {
                fill_in(to, place)
            }
        }),
        headers: rule
            .route
            .headers
            .iter()
            .flatten()
            .map(|(k, v)| {
                let is_location = is_redirect && k.eq_ignore_ascii_case("location");
                if is_location && like_next_start {
                    return (k.clone(), destination::redirect(v, &found, address));
                }
                (fill(k), fill(v))
            })
            .chain(cookies)
            .collect(),
        lists,
        groups,
    })
}

/// `isDynamicTemplatePathname`: `/\[[^/]+?\]/`
pub(crate) fn is_template(pathname: &str) -> bool {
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
    ///
    /// # Panics
    ///
    /// When the build has middleware for this request, which would be skipped. See [`Router::start`].
    #[must_use]
    pub fn resolve(&self, url: &Url, headers: &HeaderMap) -> Resolution {
        match self.start(url, headers) {
            Step::Done(resolution) => resolution,
            Step::Middleware(_) => panic!("the request for {url} must go through middleware"),
        }
    }

    /// Resolves a request up to its middleware, or to the end when none matches.
    #[must_use]
    pub fn start(&self, url: &Url, headers: &HeaderMap) -> Step {
        let is_rsc = self.like_next_start && headers.get("rsc").is_some_and(|v| v == "1");
        let mut request = Request {
            headers,
            about: About {
                origin: url.origin(),
                is_data: self.is_data_url(url),
                cookies: only_cookies(headers),
                first_query: url.query_pairs().into_owned().collect(),
                rsc: is_rsc.then(|| url.query().unwrap_or_default().to_owned()),
                keeps_query: false,
                is_other_data: self.like_next_start && self.is_other_data(url),
            },
        };
        let mut state = State {
            url: url.clone(),
            headers: HeaderMap::new(),
            status: None,
            lists: BTreeSet::new(),
            locale: None,
            is_rewritten: false,
            told: HeaderMap::new(),
        };
        if let Some(location) = self.locale_redirect(url, headers) {
            set_header(&mut state.headers, "location", &location);
            state.status = Some(307);
            return Step::Done(state.done(|_| {}));
        }
        state.locale = self.enter(&mut state.url, headers);
        if request.about.is_data {
            self.normalize_data(&mut state.url);
            self.enter_data(&mut state);
        }
        if let Flow::Done(done) = self.apply_rules(&self.before_middleware, &mut state, &request) {
            return Step::Done(*done);
        }
        // `handleNextDataRequest` finds the page also behind an address with a slash at the end, which
        // stays there with `skipTrailingSlashRedirect`. The file system finds it behind `assetPrefix` too.
        // Middleware must see that page.
        if self.like_next_start && !request.about.is_data && self.has_middleware() {
            let mut short = state.url.clone();
            let path = state.url.path();
            let path = path.strip_suffix('/').unwrap_or(path);
            let own = self.asset_data.as_ref().and_then(|asset| asset.find(path));
            let own = own.and_then(|m| Some(format!("/_next/{}", &path[m.group(1)?])));
            let own = own.map(|own| format!("{}{own}", self.base_path));
            short.set_path(own.as_deref().unwrap_or(path));
            if self.is_data_url(&short) {
                state.url = short;
                self.normalize_data(&mut state.url);
                self.enter_data(&mut state);
                request.about.is_data = true;
            }
        }
        if self.wants_middleware(&state.url, headers) {
            // `handleNextDataRequest` runs before middleware, and refuses what does not end in `.json`.
            if self.like_next_start && self.is_unknown_data(&state.url) {
                let missing = state.url.path().to_owned();
                state.headers.clear();
                return Step::Done(state.done(|r| r.missing = Some(missing)));
            }
            return Step::Middleware(Paused {
                state,
                about: request.about,
            });
        }
        Step::Done(self.finish(state, &request))
    }

    /// Goes on after middleware. `headers` are the request's, with the changes that it made.
    #[must_use]
    pub fn resume(&self, paused: Paused, headers: &HeaderMap) -> Resolution {
        let Paused { state, about } = paused;
        self.finish(state, &Request { headers, about })
    }

    fn finish(&self, mut state: State, request: &Request<'_>) -> Resolution {
        if let Flow::Done(done) = self.apply_rules(&self.before_files, &mut state, request) {
            return *done;
        }
        let exact = |url: &Url| match (&self.i18n, &state.locale) {
            (Some(_), Some(asked)) if asked.skips_api(url) => None,
            (Some(i18n), Some(asked)) => self.exact_of(i18n, asked, url, request),
            _ => self.exact(url, request),
        };
        let exact = self.data_first(&state.url, request, exact);
        if let Some(target) = exact.filter(|target| self.shows(&state, &target.pathname)) {
            let lists = std::mem::take(&mut state.lists);
            return state.done(|r| self.set_target(r, Target { lists, ..target }, request));
        }
        if let Flow::Done(done) = self.apply_rewrites(&self.after_files, &mut state, request) {
            return *done;
        }
        let dynamic = |url: &Url| match (&self.i18n, &state.locale) {
            // `checkTrue` looks at all again: `check_fs` leaves the API out after a locale.
            (Some(i18n), Some(asked)) => {
                let exact = self.exact_of(i18n, asked, url, request);
                exact.or_else(|| self.dynamic_of(i18n, asked, url, request))
            }
            _ => self.dynamic(url, request, None),
        };
        let target = if self.like_next_start {
            self.data_first(&state.url, request, dynamic)
        } else {
            dynamic(&state.url)
        };
        if let Some(target) = target.filter(|target| self.shows(&state, &target.pathname)) {
            if target.is_unknown {
                return self.nothing(state, request);
            }
            let lists = std::mem::take(&mut state.lists);
            return state.done(|r| self.set_target(r, Target { lists, ..target }, request));
        }
        if let Flow::Done(done) = self.apply_rewrites(&self.fallback, &mut state, request) {
            return *done;
        }
        self.nothing(state, request)
    }

    /// Without `useFileSystemPublicRoutes`, only a rewrite leads to a page.
    fn shows(&self, state: &State, name: &str) -> bool {
        state.is_rewritten || !self.hidden.contains(name.strip_suffix('/').unwrap_or(name))
    }

    /// No output has the address.
    fn nothing(&self, state: State, request: &Request<'_>) -> Resolution {
        let no_fallback = self.without_fallback(&state, request);
        let no_fallback = no_fallback.filter(|route| self.shows(&state, route));
        let path = state.url.path();
        // The page took the base path out of the address.
        let own = path.strip_prefix(&self.base_path);
        let missing = own.filter(|_| no_fallback.is_some()).unwrap_or(path);
        let missing = missing.to_owned();
        let locale = state.locale.as_ref();
        let locale = locale.map(|asked| asked.at_first(no_fallback.is_some()));
        state.done(|r| {
            r.missing = Some(missing);
            r.locale = locale;
            r.no_fallback = no_fallback;
        })
    }

    /// Looks for the data of a page, when the request is for data. `next start` finds the page itself,
    /// and then knows that its data is meant. A page without data, or a file, answers as always.
    fn data_first(
        &self,
        url: &Url,
        request: &Request<'_>,
        find: impl Fn(&Url) -> Option<Target>,
    ) -> Option<Target> {
        if request.about.is_data {
            let mut data = url.clone();
            self.denormalize_data(&mut data);
            let found = find(&data);
            if !self.like_next_start {
                return found;
            }
            if let Some(found) = found {
                // A page that has no data, such as one of the app folder, can be the better match.
                let page = find(url).filter(|page| {
                    self.data_name(&page.pathname)
                        .is_some_and(|own| own != found.pathname)
                });
                return page.or(Some(found));
            }
        }
        find(url)
    }

    /// The page that a path names by itself, without the rules of next.config: what the render server
    /// does with a request that did not go through the router (`handleCatchallRenderRequest`), such as
    /// that of `res.revalidate()`. The base path and a trailing slash may be there or not.
    #[must_use]
    pub fn page(&self, url: &Url, headers: &HeaderMap) -> Resolution {
        let mut page = url.clone();
        let locale = self.locale_of_page(&mut page, headers);
        Resolution {
            // The app folder has no locales.
            target: self
                .page_at(&page, headers)
                .or_else(|| self.page_at(url, headers)),
            locale,
            ..Resolution::default()
        }
    }

    fn page_at(&self, url: &Url, headers: &HeaderMap) -> Option<Target> {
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
                is_unknown: false,
            });
        }
        let request = Request {
            headers,
            about: About {
                origin: url.origin(),
                is_data: false,
                cookies: only_cookies(headers),
                first_query: url.query_pairs().into_owned().collect(),
                rsc: None,
                keeps_query: false,
                is_other_data: false,
            },
        };
        let found = self.dynamic(&url, &request, None);
        found.filter(|target| !target.is_unknown)
    }

    /// `processRoutes`
    fn apply_rules(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let seen = self.seen_by(rule, state);
            let Some(matched) =
                match_route(rule, &seen, &state.lists, request, self.like_next_start)
            else {
                continue;
            };
            if matched.is_refused {
                return state.finish(|r| r.is_refused = true);
            }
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
            if let (Some(search), Some(url)) = (&request.about.rsc, &url)
                && let origin = url.origin().ascii_serialization()
                && self.param_origins.iter().any(|o| o.find(&origin).is_some())
            {
                if state.url.path() != url.path() {
                    state.tell(REWRITTEN_PATH, url.path());
                }
                if *search != matched.own_query {
                    state.tell(REWRITTEN_QUERY, &matched.own_query);
                }
            }
            // `resHeaders: null`: what middleware told it is about a page of this site.
            for name in [REWRITTEN_PATH, REWRITTEN_QUERY] {
                state.headers.remove(name);
            }
            state.headers.extend(std::mem::take(&mut state.told));
            return Some(state.finish(|r| r.external_rewrite = url));
        }
        if self.like_next_start && destination::climbs(to) {
            return Some(state.finish(|_| {}));
        }
        let after = destination::apply(&state.url, to, self.like_next_start);
        let before = std::mem::replace(&mut state.url, after);
        // A parameter that this rewrite sets is a list only when it says so.
        let own = to.split_once('?').map_or("", |(_, query)| query);
        for (name, _) in url::form_urlencoded::parse(own.as_bytes()) {
            state.lists.remove(&*name);
        }
        state.lists.extend(matched.lists.iter().cloned());
        state.is_rewritten = true;
        self.enter_rewrite(state, matched.kept_locale.as_deref());
        // The client router shows the parameters of the page, not those of the address.
        if let Some(search) = &request.about.rsc {
            if before.path() != state.url.path() {
                let path = state.url.path().to_owned();
                state.tell(REWRITTEN_PATH, &path);
            }
            if *search != matched.own_query && !request.about.keeps_query {
                state.tell(REWRITTEN_QUERY, &matched.own_query);
            }
        }
        if state.url.origin() != request.about.origin {
            let url = state.url.clone();
            return Some(state.finish(|r| r.external_rewrite = Some(url)));
        }
        None
    }

    /// The `afterFiles` and `fallback` loops: each rewrite is followed by a look at the outputs.
    fn apply_rewrites(&self, rules: &[Compiled], state: &mut State, request: &Request<'_>) -> Flow {
        for rule in rules {
            let Some(matched) = match_route(
                rule,
                &state.url,
                &state.lists,
                request,
                self.like_next_start,
            ) else {
                continue;
            };
            if matched.is_refused {
                return state.finish(|r| r.is_refused = true);
            }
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
            if let Some(target) = self.rewritten(state, request) {
                if target.is_unknown {
                    return Flow::Done(Box::new(self.nothing(state.take(), request)));
                }
                let lists = std::mem::take(&mut state.lists);
                return state.finish(|r| self.set_target(r, Target { lists, ..target }, request));
            }
        }
        Flow::Continue
    }

    /// `resolveRewrittenPathname`
    fn rewritten(&self, state: &State, request: &Request<'_>) -> Option<Target> {
        self.data_first(&state.url, request, |url| {
            let (Some(i18n), Some(asked)) = (&self.i18n, &state.locale) else {
                return self.rewritten_to(url, request);
            };
            // `checkTrue`
            let exact = self.exact_of(i18n, asked, url, request);
            exact.or_else(|| self.dynamic_of(i18n, asked, url, request))
        })
    }

    fn rewritten_to(&self, checked: &Url, request: &Request<'_>) -> Option<Target> {
        let exact = self.output_named(checked).cloned();
        let required = exact.as_deref().filter(|p| !is_template(p));
        self.dynamic(checked, request, required).or_else(|| {
            exact.map(|pathname| Target {
                pathname,
                url_pathname: checked.path().to_owned(),
                url: checked.clone(),
                route_matches: None,
                lists: BTreeSet::new(),
                is_unknown: false,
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
            .filter_map(move |rule| match_route(rule, url, &NONE, request, self.like_next_start))
    }

    /// `checkDynamicRoutes`, and the last look at dynamic routes in `resolveRoutes`.
    fn dynamic(&self, url: &Url, request: &Request<'_>, required: Option<&str>) -> Option<Target> {
        if self.like_next_start {
            return self.dynamic_or_prerendered(request, required, |_| url);
        }
        self.dynamic_matches(url, request).find_map(|matched| {
            let pathname = destination_path(&matched, url).to_owned();
            (self.pathnames.contains(&pathname) && required.is_none_or(|r| r == pathname))
                .then(|| target(url, &matched, pathname))
        })
    }

    /// The same, with the prerender for this path when the first route that matches has one.
    /// `at` gives the address for a route.
    pub(crate) fn dynamic_or_prerendered<'a>(
        &self,
        request: &Request<'_>,
        required: Option<&str>,
        at: impl Fn(&str) -> &'a Url,
    ) -> Option<Target> {
        self.dynamic_routes.iter().find_map(|rule| {
            let to = rule.route.destination.as_deref();
            let url = at(to.unwrap_or_default().split('?').next().unwrap_or_default());
            let path = url.path();
            let found = rule.regex.find(path)?;
            let to = to.unwrap_or(path).split('?').next().unwrap_or_default();
            // The names of routes have no `$`, but that of a locale is a group.
            let route = match found.named_group("nextLocale") {
                Some(locale) => &*to.replacen("$nextLocale", &path[locale], 1),
                None => to,
            };
            let known = as_the_build_names(path.strip_suffix('/').unwrap_or(path))
                .and_then(|name| self.prerendered.get_key_value(&name));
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
                    is_unknown: false,
                });
            }
            let Some(matched) = match_route(rule, url, &NONE, request, true) else {
                // The page has no such path (`fallback: false`). `next start` then routes once more
                // (`NoFallbackError` in `router-server.ts`). But the page took the base path out of the
                // address (`handleBasePath`), so nothing else matches.
                return (!self.base_path.is_empty()).then(|| Target {
                    pathname: route.to_owned(),
                    url_pathname: path.to_owned(),
                    url: url.clone(),
                    route_matches: None,
                    lists: BTreeSet::new(),
                    is_unknown: true,
                });
            };
            Some(target(url, &matched, route.to_owned()))
        })
    }

    /// The output that the path of a request names.
    pub(crate) fn output_named(&self, url: &Url) -> Option<&String> {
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
        let path = path.strip_suffix('/').unwrap_or(path);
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
    pub(crate) fn exact(&self, url: &Url, request: &Request<'_>) -> Option<Target> {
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
            is_unknown: false,
        }))
    }

    /// Sets the target and the headers of `onMatch` rules (`applyOnMatchHeaders`).
    fn set_target(&self, resolution: &mut Resolution, target: Target, request: &Request<'_>) {
        // Files do not get to the server that looks at it.
        let is_file = || self.files.values().any(|file| *file == target.pathname);
        if request.about.is_other_data && !is_file() {
            return;
        }
        for rule in &self.on_match {
            if let Some(matched) =
                match_route(rule, &target.url, &NONE, request, self.like_next_start)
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
        is_unknown: false,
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
