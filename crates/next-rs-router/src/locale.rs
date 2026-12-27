//! `i18n` of next.config, as `next start` applies it: the locale parts of `resolve-routes.ts`,
//! `filesystem.ts` and `get-locale-redirect.ts`.
//!
//! The build names each page once for every locale (`/en/about`). Rules see an address that always has a
//! locale, also when the client gave none.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use http::HeaderMap;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::conditions::{first_cookie, node_header};
use crate::resolve::{Request, State};
use crate::{Compiled, Router, Target};

/// `i18n` of next.config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct I18n {
    pub locales: Vec<String>,
    pub default_locale: String,
    /// `localeDetection`: the home page leads to the locale of the visitor.
    pub detection: bool,
    /// `assetPrefix` when it is a path: the language comes after it. `next start` does not find that of a URL.
    #[serde(default)]
    pub asset_prefix: String,
    #[serde(default)]
    pub domains: Vec<DomainLocale>,
}

/// A domain with a default locale of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainLocale {
    pub domain: String,
    pub default_locale: String,
    #[serde(default)]
    pub locales: Vec<String>,
    #[serde(default)]
    pub http: bool,
}

/// Which part of the app an output belongs to. Only pages of the Pages Router have a locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Owner {
    App,
    Pages,
}

/// The locale of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locale {
    pub name: String,
    /// That of the domain, or of the app.
    pub default: String,
}

/// What a request says about its locale, while routing changes the address.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub locale: Locale,
    /// `initialLocaleResult.detectedLocale`, or the default one.
    first: String,
    /// `localePathWasInferred`: the address has a locale that the client did not write.
    inferred: bool,
    /// The client wrote a locale.
    is_explicit: bool,
    /// `checkLocaleApi`: an address such as `/fr/api/a`. API routes have no locale.
    api: Option<String>,
}

impl Asked {
    /// The look at files and pages before the rewrites (`check_fs`): it leaves out what a rule leads to
    /// under `/api` when the client wrote a locale.
    pub fn skips_api(&self, url: &Url) -> bool {
        self.is_explicit && has_prefix(url.path(), "/api")
    }

    /// For an address that no output has: the page for "not found" follows what the client wrote. A page
    /// without the path took the locale out of the address, and `next start` then begins again.
    pub fn at_first(&self, had_page: bool) -> Locale {
        let default = &self.locale.default;
        Locale {
            name: if had_page { default } else { &self.first }.clone(),
            default: self.locale.default.clone(),
        }
    }
}

/// The addresses under which the parts of the app know a path.
struct Places<'a> {
    file: Cow<'a, Url>,
    app: Cow<'a, Url>,
    /// Whether the path can name an output of the app folder. A dynamic route is not so strict.
    in_app: bool,
    page: Cow<'a, Url>,
}

/// `pathHasPrefix`
fn has_prefix(path: &str, prefix: &str) -> bool {
    let rest = path.strip_prefix(prefix);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `normalizeLocalePath`: the locale that a path starts with, and what comes after it.
fn split<'a, 'l>(
    path: &'a str,
    locales: impl IntoIterator<Item = &'l String>,
) -> Option<(&'l str, &'a str)> {
    let rest = path.strip_prefix('/')?;
    let segment = rest.split('/').next().filter(|s| !s.is_empty())?;
    let mut locales = locales.into_iter();
    let locale = locales.find(|l| l.to_lowercase() == segment.to_lowercase())?;
    let after = &rest[segment.len()..];
    Some((locale, if after.is_empty() { "/" } else { after }))
}

impl I18n {
    /// `detectDomainLocale`, by the name of the host or by a locale.
    fn domain(&self, host: Option<&str>, locale: Option<&str>) -> Option<&DomainLocale> {
        let locale = locale.map(str::to_lowercase);
        let is_locale = |own: &String| locale.as_ref() == Some(&own.to_lowercase());
        self.domains.iter().find(|item| {
            let name = item.domain.split(':').next().unwrap_or_default();
            host == Some(name.to_lowercase().as_str())
                || is_locale(&item.default_locale)
                || item.locales.iter().any(is_locale)
        })
    }

    fn domain_of(&self, headers: &HeaderMap) -> Option<&DomainLocale> {
        self.domain(host(headers).as_deref(), None)
    }

    fn default_for<'a>(&'a self, domain: Option<&'a DomainLocale>) -> &'a str {
        domain.map_or(&self.default_locale, |domain| &domain.default_locale)
    }

    /// `getLocaleRedirect`, for the home page: where the visitor should go. `search` has its `?`.
    fn redirect(
        &self,
        headers: &HeaderMap,
        home: impl Fn(&str) -> String,
        search: &str,
    ) -> Option<String> {
        let own = self.domain_of(headers);
        let default = self.default_for(own);
        let preferred = node_header(headers, "accept-language")
            .and_then(|header| preferred_language(&header, &self.locales));
        let of_cookie = first_cookie(headers, "NEXT_LOCALE").and_then(|name| {
            let mut locales = self.locales.iter();
            locales.find(|l| l.to_lowercase() == name.to_lowercase())
        });
        let detected = own
            .map(|domain| &domain.default_locale)
            .or(of_cookie)
            .or(preferred)
            .unwrap_or(&self.default_locale);
        let better = preferred.and_then(|locale| self.domain(None, Some(locale)));
        if let (Some(own), Some(better), Some(preferred)) = (own, better, preferred) {
            let is_its_default = better.default_locale == *preferred;
            if better.domain != own.domain || !is_its_default {
                let scheme = if better.http { "http" } else { "https" };
                let locale = if is_its_default { "" } else { preferred };
                return Some(format!("{scheme}://{}/{locale}", better.domain));
            }
        }
        let differs = detected.to_lowercase() != default.to_lowercase();
        differs.then(|| home(detected) + search)
    }
}

/// `getHostname`
fn host(headers: &HeaderMap) -> Option<String> {
    let host = node_header(headers, "host")?;
    Some(host.split(':').next()?.to_lowercase())
}

/// `parseFloat` of a weight. `None` is `NaN`. It reads the text once: a client can send a long one.
fn weight(text: &str) -> Option<f64> {
    let digits = |from: usize| {
        let rest = text.as_bytes()[from..].iter();
        from + rest.take_while(|b| b.is_ascii_digit()).count()
    };
    let sign = |at: usize| at + usize::from(text[at..].starts_with(['+', '-']));
    let whole = digits(sign(0));
    let mut end = whole;
    if text[end..].starts_with('.') {
        end = digits(end + 1);
    }
    if text[end..].starts_with(['e', 'E']) {
        let power = sign(end + 1);
        let last = digits(power);
        end = if last > power { last } else { end };
    }
    text[..end].parse().ok()
}

/// `acceptLanguage` (`server/accept-header.ts`). `None` also for a header that it cannot read.
fn preferred_language<'a>(header: &str, locales: &'a [String]) -> Option<&'a String> {
    struct Selection {
        token: String,
        rank: Option<usize>,
        weight: f64,
    }
    // Each locale under its name, and under the start of its name when nothing else has that.
    let mut known: Vec<(String, &String, usize)> = vec![];
    let mut count = 0;
    for locale in locales {
        let lower = locale.to_lowercase();
        let at = count;
        count += 1;
        match known.iter_mut().find(|(name, ..)| *name == lower) {
            Some(entry) => (entry.1, entry.2) = (locale, at),
            None => known.push((lower.clone(), locale, at)),
        }
        let mut name = lower.as_str();
        while let Some((start, _)) = name.rsplit_once('-') {
            if !known.iter().any(|(other, ..)| other == start) {
                known.push((start.to_owned(), locale, count));
                count += 1;
            }
            name = start;
        }
    }
    let places: HashMap<&str, usize> = (known.iter().enumerate())
        .map(|(at, (name, ..))| (&**name, at))
        .collect();
    let find = |token: &str| places.get(token).map(|at| &known[*at]);
    let header = header.replace([' ', '\t'], "");
    let mut named = HashSet::new();
    let mut selections = vec![];
    for part in header.split(',').filter(|part| !part.is_empty()) {
        let params: Vec<&str> = part.split(';').collect();
        let token = params[0].to_lowercase();
        if params.len() > 2 || token.is_empty() {
            return None;
        }
        named.insert(token.clone());
        let mut selection = Selection {
            rank: find(&token).map(|(.., at)| *at),
            token,
            weight: 1.0,
        };
        if let Some(param) = params.get(1) {
            let mut pair = param.split('=');
            let (key, value) = (pair.next(), pair.next());
            let value = value.filter(|v| !v.is_empty())?;
            if !matches!(key, Some("q" | "Q")) {
                return None;
            }
            match weight(value) {
                Some(0.0) => continue,
                Some(q) if (0.001..=1.0).contains(&q) => selection.weight = q,
                _ => {}
            }
        }
        selections.push(selection);
    }
    selections.sort_by(|a, b| {
        let rank = |s: &Selection| s.rank.unwrap_or(usize::MAX);
        b.weight.total_cmp(&a.weight).then(rank(a).cmp(&rank(b)))
    });
    let any = known.iter().find(|(name, ..)| !named.contains(name));
    selections.iter().find_map(|Selection { token, .. }| {
        let found = if token == "*" { any } else { find(token) };
        found.map(|(_, locale, _)| *locale)
    })
}

impl Router {
    /// The path after the base path.
    fn inside<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.strip_prefix(&self.base_path)?;
        match rest {
            "" => Some("/"),
            rest if rest.starts_with('/') => Some(rest),
            _ => None,
        }
    }

    /// The address of a path of a locale. `rest` is what comes after the locale.
    fn localized(&self, had_base: bool, locale: &str, rest: &str, slash: bool) -> String {
        let base = if had_base { &*self.base_path } else { "" };
        let rest = if rest == "/" { "" } else { rest };
        let mut path = format!("{base}/{locale}{rest}");
        if slash && !path.ends_with('/') {
            path.push('/');
        }
        path
    }

    /// The home page leads a visitor to another locale (`router-server.ts`).
    pub(crate) fn locale_redirect(&self, url: &Url, headers: &HeaderMap) -> Option<String> {
        let i18n = self.i18n.as_ref().filter(|i18n| i18n.detection)?;
        // `removePathPrefix` leaves other paths as they are, so `/` counts too when there is a base path.
        let path = self.inside(url.path()).unwrap_or(url.path());
        if !matches!(path, "/" | "/index" | "/index/") {
            return None;
        }
        let slash = self.home_slash;
        let home = |locale: &str| format!("{}/{locale}{slash}", self.base_path);
        i18n.redirect(headers, home, &url[url::Position::AfterPath..])
    }

    /// Finds the locale of a request, and puts it into the address when it is not there.
    pub(crate) fn enter(&self, url: &mut Url, headers: &HeaderMap) -> Option<Asked> {
        let i18n = self.i18n.as_ref()?;
        let path = url.path().to_owned();
        let inside = self.inside(&path);
        // Without a base path, all is inside, and `assetPrefix` still counts.
        let own = inside.filter(|_| !self.base_path.is_empty());
        let of_assets = || {
            let rest = path.strip_prefix(&i18n.asset_prefix)?;
            let is_whole = rest.is_empty() || rest.starts_with('/');
            (is_whole && !i18n.asset_prefix.is_empty()).then_some(rest)
        };
        let own = own.or_else(of_assets).unwrap_or(&path);
        let own = if own.is_empty() { "/" } else { own };
        let default = i18n.default_for(i18n.domain_of(headers)).to_owned();
        let found = split(own, &i18n.locales);
        // The render server reads it from the address of data too (`getNextPathnameInfo`).
        let data = inside.and_then(|p| p.strip_prefix("/_next/data/")?.strip_suffix(".json"));
        let page = data.and_then(|p| p.find('/').map(|at| &p[at..]));
        let data = page.and_then(|p| split(p, &i18n.locales));
        let first = found.or(data).map_or(&*default, |(locale, _)| locale);
        let is_api = found.is_some_and(|(_, rest)| has_prefix(rest, "/api"));
        let inferred = found.is_none() && !own.starts_with("/_next/");
        if inferred {
            let slash = path.ends_with('/') && self.adds_slash;
            let has_base = has_prefix(&path, &self.base_path);
            url.set_path(&self.localized(has_base, &default, own, slash));
        }
        Some(Asked {
            first: first.to_owned(),
            locale: Locale {
                name: first.to_owned(),
                default,
            },
            inferred,
            is_explicit: found.is_some(),
            api: is_api.then_some(path),
        })
    }

    /// The path of the page in the address of its data, without the end.
    fn data_path<'a>(&self, path: &'a str) -> Option<&'a str> {
        let page = self.inside(path)?.strip_prefix("/_next/data/")?;
        let page = page.strip_prefix(&*self.build_id)?;
        page.starts_with('/').then_some(())?;
        page.strip_suffix(".json")
    }

    /// The route `middleware_next_data`: the address of data became that of its page.
    pub(crate) fn enter_data(&self, state: &mut State) {
        let (Some(i18n), Some(asked)) = (&self.i18n, &mut state.locale) else {
            return;
        };
        let path = state.url.path();
        let own = self.inside(path).unwrap_or(path);
        if let Some((locale, _)) = split(own, &i18n.locales) {
            locale.clone_into(&mut asked.locale.name);
        } else if !own.starts_with("/_next/") {
            let slash = path.ends_with('/') && self.adds_slash;
            let path = self.localized(true, &asked.locale.default, own, slash);
            state.url.set_path(&path);
        }
    }

    /// What a rule compares. Those of Next.js itself, such as the one for a slash at the end, do not
    /// see the default locale.
    pub(crate) fn seen_by<'a>(&self, rule: &Compiled, state: &'a State) -> Cow<'a, Url> {
        let url = Cow::Borrowed(&state.url);
        let (Some(i18n), Some(asked), true) = (&self.i18n, &state.locale, rule.route.priority)
        else {
            return url;
        };
        let path = url.path();
        let inside = self.inside(path);
        let own = inside.unwrap_or(path);
        let Some((_, rest)) =
            split(own, &i18n.locales).filter(|(locale, _)| *locale == asked.locale.default)
        else {
            return url;
        };
        let base = inside.map_or("", |_| &self.base_path);
        let is_home = rest == "/" && !base.is_empty();
        let mut seen = format!("{base}{}", if is_home { "" } else { rest });
        if path.ends_with('/') && self.adds_slash && !seen.ends_with('/') {
            seen.push('/');
        }
        let mut url = url.into_owned();
        url.set_path(&seen);
        Cow::Owned(url)
    }

    /// A rule of next.config rewrote the address. `kept` is the locale that a rule for all locales
    /// passed on.
    pub(crate) fn enter_rewrite(&self, state: &mut State, kept: Option<&str>) {
        let (Some(i18n), Some(asked)) = (&self.i18n, &mut state.locale) else {
            return;
        };
        let path = state.url.path();
        let found = split(self.inside(path).unwrap_or(path), &i18n.locales);
        if let Some((locale, _)) = found {
            locale.clone_into(&mut asked.locale.name);
        }
        asked.inferred &= kept.is_some() && kept == found.map(|(locale, _)| locale);
    }

    /// The same for middleware, which says itself whether it added the locale.
    pub(crate) fn enter_middleware_rewrite(&self, state: &mut State, inferred: bool) {
        self.enter_rewrite(state, None);
        if let Some(asked) = &mut state.locale {
            asked.inferred = inferred;
        }
    }

    /// `getItem` and `checkTrue` look in several places, each with its own idea of a locale.
    fn places<'a>(&self, i18n: &I18n, url: &'a Url, asked: &Asked, is_data: bool) -> Places<'a> {
        let path = url.path();
        let plain = Places {
            file: Cow::Borrowed(url),
            app: Cow::Borrowed(url),
            in_app: true,
            page: Cow::Borrowed(url),
        };
        let at = |path: &str| {
            let mut url = url.clone();
            url.set_path(path);
            Cow::Owned(url)
        };
        if let Some(page) = self.data_path(path) {
            let found = split(page, &i18n.locales);
            // Without middleware, `next start` has no data for an address without a locale
            // (`handleNextDataRequest`).
            let found = found.or_else(|| is_data.then_some((&*asked.locale.name, page)));
            let Some((locale, rest)) = found else {
                return plain;
            };
            // Middleware saw the address of a page, and `/index` is none.
            let is_home = rest == "/" || (rest == "/index" && !is_data);
            let rest = if is_home { "" } else { rest };
            let (base, build) = (&self.base_path, &self.build_id);
            let path = format!("{base}/_next/data/{build}/{locale}{rest}.json");
            return Places {
                page: at(&path),
                ..plain
            };
        }
        let Some(own) = self.inside(path).filter(|p| !p.starts_with("/_next/")) else {
            return plain;
        };
        let base = &self.base_path;
        let found = split(own, &i18n.locales);
        let (locale, rest) = found.unwrap_or((&asked.locale.name, own));
        let page = self.localized(true, locale, rest, path.ends_with('/') && rest == "/");
        // "legacy behavior allows visiting static assets under default locale but no other locale"
        let of_domains = i18n.domains.iter().map(|domain| &domain.default_locale);
        let defaults = std::iter::once(&i18n.default_locale).chain(of_domains);
        let file = split(own, defaults).map_or(own, |(_, rest)| rest);
        let app = if asked.inferred { rest } else { own };
        Places {
            file: at(&format!("{base}{file}")),
            app: at(&format!("{base}{app}")),
            in_app: !asked.inferred || found.is_none_or(|(l, _)| l == i18n.default_locale),
            page: at(&page),
        }
    }

    /// `name` can have a slash at the end.
    fn owner(&self, name: &str) -> Option<Owner> {
        let own = self.owners.get(name);
        own.or_else(|| self.owners.get(name.strip_suffix('/')?))
            .copied()
    }

    /// The dynamic route of a path that it has no page for (`fallback: false`). The build gives such a
    /// route a condition, for draft mode.
    pub(crate) fn without_fallback(&self, state: &State, request: &Request<'_>) -> Option<String> {
        let places = self.i18n.as_ref().zip(state.locale.as_ref());
        let places =
            places.map(|(i18n, asked)| self.places(i18n, &state.url, asked, request.about.is_data));
        let url = places.as_ref().map_or(&state.url, |places| &places.page);
        let rule = self
            .dynamic_routes
            .iter()
            .find(|rule| !rule.route.has.is_empty() && rule.regex.find(url.path()).is_some())?;
        let groups = rule.regex.find(url.path())?;
        let route = rule.route.destination.as_deref()?.split('?').next()?;
        let locale = groups.named_group("nextLocale");
        let locale = locale.map_or("", |range| &url.path()[range]);
        Some(route.replacen("$nextLocale", locale, 1))
    }

    /// `getItem`, for an app with locales.
    pub(crate) fn exact_of(
        &self,
        i18n: &I18n,
        asked: &Asked,
        url: &Url,
        request: &Request<'_>,
    ) -> Option<Target> {
        if asked.api.as_deref() == Some(url.path()) {
            return None;
        }
        let places = self.places(i18n, url, asked, request.about.is_data);
        let named = |place: &Url, owner| {
            let name = self.output_named(place)?;
            (self.owner(name) == owner).then_some(())
        };
        // `getItem` compares the address of images before it takes a locale off.
        let is_image = self.inside(places.file.path()) == Some("/_next/image");
        if is_image && places.file.path() != url.path() {
            return None;
        }
        if named(&places.file, None).is_some() {
            return self.exact(&places.file, request);
        }
        if places.in_app && named(&places.app, Some(Owner::App)).is_some() {
            return self.exact(&places.app, request);
        }
        named(&places.page, Some(Owner::Pages))?;
        self.exact(&places.page, request)
    }

    /// The dynamic routes in `checkTrue`, for an app with locales.
    pub(crate) fn dynamic_of(
        &self,
        i18n: &I18n,
        asked: &Asked,
        url: &Url,
        request: &Request<'_>,
    ) -> Option<Target> {
        if asked.api.as_deref() == Some(url.path()) {
            return None;
        }
        let places = self.places(i18n, url, asked, request.about.is_data);
        self.dynamic_or_prerendered(request, None, |route| match self.owner(route) {
            Some(Owner::App) => &places.app,
            _ => &places.page,
        })
    }

    /// The locale of a request that names a page by itself.
    pub(crate) fn locale_of_page(&self, url: &mut Url, headers: &HeaderMap) -> Option<Locale> {
        let i18n = self.i18n.as_ref()?;
        let asked = self.enter(url, headers)?;
        let places = self.places(i18n, url, &asked, false);
        let page = places.page.into_owned();
        *url = page;
        Some(asked.locale)
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderMap;
    use serde_json::json;
    use url::Url;

    use super::{preferred_language, split};
    use crate::Router;

    fn locales(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    fn router(more: &serde_json::Value) -> Router {
        let mut config = json!({
            "buildId": "b", "basePath": "", "likeNextStart": true, "routes": {},
            "pathnames": ["/en", "/en/a", "/fr/a", "/en/api/x", "/fr/api/x", "/x.txt", "/still"],
            "files": { "/x.txt": "/x.txt" },
            "owners": { "/en": "pages", "/en/a": "pages", "/fr/a": "pages", "/en/api/x": "pages", "/fr/api/x": "pages", "/still": "app" },
            "i18n": { "locales": ["en", "fr"], "defaultLocale": "en", "detection": true },
        });
        for (key, value) in more.as_object().expect("object") {
            config[key] = value.clone();
        }
        Router::new(serde_json::from_value(config).expect("config")).expect("router")
    }

    /// `getItem` and `checkLocaleApi`.
    #[test]
    fn rte_6_each_part_of_the_app_has_its_own_idea_of_a_locale() {
        let router = router(&json!({}));
        for (path, wanted, locale) in [
            ("/", Some("/en"), "en"),
            ("/a", Some("/en/a"), "en"),
            ("/FR/a", Some("/fr/a"), "fr"),
            ("/fr/b", None, "fr"),
            ("/x.txt", Some("/x.txt"), "en"),
            ("/en/x.txt", Some("/x.txt"), "en"),
            ("/fr/x.txt", None, "fr"),
            ("/api/x", Some("/en/api/x"), "en"),
            ("/fr/api/x", None, "fr"),
            ("/still", Some("/still"), "en"),
            ("/en/still", None, "en"),
        ] {
            let url = Url::parse(&format!("http://h{path}")).expect("url");
            let got = router.resolve(&url, &HeaderMap::new());
            let name = got.target.as_ref().map(|target| target.pathname.as_str());
            assert_eq!(name, wanted, "{path}");
            assert_eq!(got.locale.expect("locale").name, locale, "{path}");
        }
    }

    /// The answers are from `normalizeLocalePath` of Next.js 16.5.3.
    #[test]
    fn rte_6_a_path_starts_with_a_locale_in_any_case() {
        let list = locales(&["en", "nl-NL"]);
        for (path, wanted) in [
            ("/", None),
            ("/en", Some(("en", "/"))),
            ("/en/", Some(("en", "/"))),
            ("/NL-nl/a/b", Some(("nl-NL", "/a/b"))),
            ("/enx", None),
            ("/a/en", None),
            ("//en", None),
        ] {
            assert_eq!(split(path, &list), wanted, "{path}");
        }
    }

    /// The answers are from `acceptLanguage` of Next.js 16.5.3.
    #[test]
    fn rte_6_the_language_that_a_browser_prefers() {
        let list = locales(&["en", "fr", "nl-NL", "nl", "de"]);
        for (header, wanted) in LANGUAGES {
            let got = preferred_language(header, &list).map(String::as_str);
            assert_eq!(got, wanted, "{header}");
        }
    }

    const LANGUAGES: [(&str, Option<&str>); 20] = [
        ("fr", Some("fr")),
        ("fr-FR,fr;q=0.9", Some("fr")),
        ("nl-BE, nl;q=0.8", Some("nl")),
        ("NL-nl", Some("nl-NL")),
        ("de;q=0.5, fr;q=0.7", Some("fr")),
        ("xx", None),
        ("*", Some("en")),
        ("en, *;q=0.5", Some("en")),
        ("en;q=0, *", Some("fr")),
        ("fr;q=0", None),
        ("fr;q=2, de;q=0.9", Some("fr")),
        ("de, fr;q=0.0001", Some("fr")),
        ("fr;q=x, de", Some("fr")),
        (";", None),
        ("fr;x=1", None),
        ("fr;q=1;a=1", None),
        ("", None),
        (",fr", Some("fr")),
        ("fr;q=0.5x, de;q=0.6", Some("de")),
        ("de;q=1e-1, fr;q=.2", Some("fr")),
    ];

    /// The start of a name counts for the first locale that has it, unless it is a locale itself.
    #[test]
    fn rte_6_a_language_without_its_region() {
        let list = locales(&["nl-NL", "fr-CA", "fr"]);
        for (header, wanted) in [
            ("nl", Some("nl-NL")),
            ("fr", Some("fr")),
            ("fr-BE", None),
            ("*", Some("nl-NL")),
        ] {
            let got = preferred_language(header, &list).map(String::as_str);
            assert_eq!(got, wanted, "{header}");
        }
    }
}
