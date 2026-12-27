//! Route matching: a port of `@next/routing` 16.5.3 (`packages/next-routing/src`), the router that
//! Next.js publishes for adapters. Each function names the one it follows. The tests compare every
//! result with the original (`fixtures/router`).
//!
//! Middleware is not code that a router can run: [`Router::start`] stops where its turn is, and
//! [`Router::resume`] goes on with its answer. Locales (`locale.rs`) are those of `next start`.

mod conditions;
mod destination;
mod locale;
mod middleware;
mod next_data;
mod resolve;

pub use destination::{encode_query, without_repeated_slashes};
pub use locale::{DomainLocale, I18n, Locale, Owner};
pub use middleware::Paused;
pub use resolve::{REWRITTEN_PATH, REWRITTEN_QUERY};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use http::HeaderMap;
use regress::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

/// `RouteHas`: a condition on the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    #[serde(rename = "type")]
    pub kind: ConditionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConditionKind {
    Header,
    Cookie,
    Query,
    Host,
}

/// `Route`: one rule of a routing phase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    /// A JavaScript regular expression.
    pub source_regex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    /// The cookies of a rule that sets several. They are not in `headers`, which has one for a name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cookies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub has: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// A rule of Next.js itself, such as the one for a slash at the end.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub priority: bool,
    /// Of a rewrite for all locales: its destination starts with the locale, which is the first group.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keeps_locale: bool,
    /// Of a rewrite: how many parameters its author wrote in the destination. The build adds those of
    /// the source behind them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_query: Option<usize>,
    /// Of a rewrite: the parameters that the build added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// Those of them that are lists (`:path*`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<String>,
    /// Of a rewrite with parameters in its path: what changes when the request has none of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_absent: Option<WhenAbsent>,
    /// The parameters that the app wrote as one value (`:tag`, not `:tag*`). With several, the request fails.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub single: Vec<String>,
}

/// The parameters that go into the query of a rewrite when the request has none of those in its path
/// (`appendParamsToQuery` in `prepareDestination`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WhenAbsent {
    /// The numbers of the groups in the path.
    pub groups: Vec<String>,
    pub query: String,
    pub added: Vec<String>,
    pub lists: Vec<String>,
}

/// The `routing` object of `onBuildComplete`, in the order Next.js applies it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Routing {
    pub case_sensitive: bool,
    pub should_normalize_next_data: bool,
    pub before_middleware: Vec<Route>,
    pub middleware_matchers: Vec<Route>,
    pub before_files: Vec<Route>,
    pub after_files: Vec<Route>,
    pub dynamic_routes: Vec<Route>,
    pub on_match: Vec<Route>,
    pub fallback: Vec<Route>,
}

/// What a [`Router`] needs to know about one build.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterConfig {
    pub build_id: String,
    pub base_path: String,
    /// The pathname of every output of the build.
    pub pathnames: BTreeSet<String>,
    pub routes: Routing,
    /// Do as `next start` does where `@next/routing` differs from it. The goldens of
    /// `@next/routing` leave it off.
    ///
    /// - A file is also found by some other encodings of its path (`getItem` in
    ///   `server/lib/router-utils/filesystem.ts`). A page has one spelling: the rules of next.config
    ///   see the path as it is, so another would get past them.
    /// - A prerendered path of a dynamic route is found through its route, after the rewrites.
    /// - A rewrite can give a query parameter several values (`prepareDestination`).
    /// - The case of a dynamic route counts, and cookies of several rules add up.
    /// - Conditions follow `matchHas` (`shared/lib/router/utils/prepare-destination.ts`).
    #[serde(default)]
    pub like_next_start: bool,
    /// Addresses of pages end in a slash (`trailingSlash` of next.config).
    #[serde(default)]
    pub trailing_slash: bool,
    /// `skipProxyUrlNormalize` of next.config.
    #[serde(default)]
    pub skips_url_normalize: bool,
    /// `experimental.clientParamParsingOrigins`: patterns of other sites that hear of rewrites.
    #[serde(default)]
    pub param_origins: Vec<String>,
    /// The pathnames that are files, by their decoded form.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// The prerendered paths of dynamic routes, each with the pathname of its route.
    #[serde(default)]
    pub prerendered: BTreeMap<String, String>,
    /// The pathnames that only rewrites lead to (`useFileSystemPublicRoutes: false`).
    #[serde(default)]
    pub hidden: BTreeSet<String>,
    /// `i18n` of next.config. Only with `like_next_start`.
    #[serde(default)]
    pub i18n: Option<I18n>,
    /// With `i18n`: the part of the app that each output belongs to. Files have none.
    #[serde(default)]
    pub owners: BTreeMap<String, Owner>,
    /// The path of `assetPrefix`.
    #[serde(default)]
    pub asset_prefix: String,
}

/// Why a build's routing cannot be used.
#[derive(Debug)]
pub enum RouterError {
    /// Without `like_next_start`, nothing asks for the turn of middleware.
    Middleware,
    BadRegex {
        source: String,
        error: String,
    },
}

impl fmt::Display for RouterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Middleware => f.write_str("only a server can run middleware"),
            Self::BadRegex { source, error } => {
                write!(f, "cannot compile the route pattern {source}: {error}")
            }
        }
    }
}

impl std::error::Error for RouterError {}

/// The output that a request resolves to.
#[derive(Debug, Clone)]
pub struct Target {
    /// `resolvedPathname`: the pathname of the output, for example `/blog/[slug]`.
    pub pathname: String,
    /// `invocationTarget.pathname`: the concrete pathname after rewrites, for example `/blog/a`.
    pub url_pathname: String,
    /// The URL after rewrites. Its query is `resolvedQuery`; it includes the `nxtP` parameters.
    pub url: Url,
    /// `routeMatches`: the groups of the dynamic route, by number and by name.
    pub route_matches: Option<BTreeMap<String, String>>,
    /// The parameters of the query that are lists, whatever their number of values.
    pub lists: BTreeSet<String>,
    /// Nothing answers: the page has no such path, and routing ends there. It does not leave this crate.
    pub(crate) is_unknown: bool,
}

/// `ResolveRoutesResult`. With no target, redirect, rewrite or status, nothing matched (404).
#[derive(Debug, Clone, Default)]
pub struct Resolution {
    pub external_rewrite: Option<Url>,
    pub redirect: Option<(Url, u16)>,
    pub target: Option<Target>,
    /// Set by a rule. With a `location` header and no target, it is a redirect to send as it is.
    pub status: Option<u16>,
    /// To add to the response.
    pub headers: HeaderMap,
    /// The path that no output has, after the rewrites.
    pub missing: Option<String>,
    /// The dynamic route of that path, which has pages only for others (`fallback: false`).
    pub no_fallback: Option<String>,
    /// The locale of the page, or of the page for "not found".
    pub locale: Option<Locale>,
    /// A rule has a place for one value, and the request has several (`safeCompile` throws). It must fail.
    pub is_refused: bool,
}

/// Where [`Router::start`] stops.
#[derive(Debug)]
pub enum Step {
    Done(Resolution),
    /// Middleware must see the request now. Then call [`Router::resume`].
    Middleware(Paused),
}

/// The requests that must reach the handler of a prerendered page (`bypassFor` of the build).
pub struct Bypass(Vec<conditions::Compiled>);

impl Bypass {
    #[must_use]
    pub fn new(list: &[Condition]) -> Self {
        let compile = |condition: &Condition| {
            // Names of crawlers, in any case (`shouldServeStreamingMetadata` in
            // `server/lib/streaming-metadata.ts`).
            let is_agent = condition.key.as_deref() == Some("user-agent");
            let flags = if is_agent { "i" } else { "" };
            conditions::Compiled::with_flags(condition.clone(), flags)
        };
        Self(list.iter().map(compile).collect())
    }

    /// Whether the request meets at least one condition.
    #[must_use]
    pub fn matches(&self, url: &Url, headers: &HeaderMap) -> bool {
        let one = |c: &conditions::Compiled| {
            conditions::check_has(std::slice::from_ref(c), url, headers).is_some()
        };
        self.0.iter().any(one)
    }
}

/// A route with its pattern compiled.
struct Compiled {
    route: Route,
    regex: Regex,
    has: Vec<conditions::Compiled>,
    missing: Vec<conditions::Compiled>,
}

/// Resolves requests against the routes of one build.
pub struct Router {
    build_id: String,
    base_path: String,
    pathnames: BTreeSet<String>,
    like_next_start: bool,
    /// What the address of a home page in another language ends in (`getLocaleRedirect`).
    home_slash: &'static str,
    /// `maybeAddTrailingSlash`
    adds_slash: bool,
    files: BTreeMap<String, String>,
    hidden: BTreeSet<String>,
    prerendered: BTreeMap<String, String>,
    i18n: Option<I18n>,
    owners: BTreeMap<String, Owner>,
    /// Data behind `assetPrefix`: what the rule of the build for it matches (`load-custom-routes.ts`).
    asset_data: Option<Regex>,
    param_origins: Vec<Regex>,
    normalize_next_data: bool,
    before_middleware: Vec<Compiled>,
    middleware: Vec<Compiled>,
    before_files: Vec<Compiled>,
    after_files: Vec<Compiled>,
    dynamic_routes: Vec<Compiled>,
    on_match: Vec<Compiled>,
    fallback: Vec<Compiled>,
}

fn compile_all(sources: &[String]) -> Result<Vec<Regex>, RouterError> {
    let one = |source: &String| {
        Regex::new(source).map_err(|e| RouterError::BadRegex {
            source: source.clone(),
            error: e.to_string(),
        })
    };
    sources.iter().map(one).collect()
}

fn asset_data(prefix: &str, flags: &str) -> Result<Option<Regex>, RouterError> {
    if prefix.is_empty() {
        return Ok(None);
    }
    let mut source = "^".to_owned();
    for c in prefix.chars() {
        if r"\^$.*+?()[]{}|/".contains(c) {
            source.push('\\');
        }
        source.push(c);
    }
    source.push_str(r"\/_next\/(data\/.*)$");
    let regex = Regex::with_flags(&source, flags);
    regex.map(Some).map_err(|e| RouterError::BadRegex {
        source,
        error: e.to_string(),
    })
}

impl Router {
    /// `pathCouldBeIntercepted`: whether the answer for this URL can depend on the page that the
    /// client comes from. The build makes such a rewrite for each interception route. `pathname` is the
    /// one after the rewrites, so it can also be the interception route (`isInterceptionRouteAppPath`).
    #[must_use]
    pub fn could_be_intercepted(&self, pathname: &str) -> bool {
        let markers = ["(.)", "(..)", "(...)"];
        let intercepts = |segment: &str| markers.iter().any(|marker| segment.starts_with(marker));
        pathname.split('/').any(intercepts)
            || self.before_files.iter().any(|compiled| {
                let from_page = |c: &Condition| c.key.as_deref() == Some("next-url");
                compiled.route.has.iter().any(from_page) && compiled.regex.find(pathname).is_some()
            })
    }

    /// Compiles the routes.
    ///
    /// # Errors
    ///
    /// Returns an error when the build uses routing that is not supported, or when a pattern does
    /// not compile. A route is never dropped in silence.
    pub fn new(config: RouterConfig) -> Result<Self, RouterError> {
        let routes = config.routes;
        if !routes.middleware_matchers.is_empty() && !config.like_next_start {
            return Err(RouterError::Middleware);
        }
        let flags = if routes.case_sensitive { "" } else { "i" };
        // `getRouteRegex`: the case of a route counts.
        let dynamic_flags = if config.like_next_start { "" } else { flags };
        let compile = |list: Vec<Route>, flags: &str| -> Result<Vec<Compiled>, RouterError> {
            list.into_iter()
                .map(|route| {
                    let regex = Regex::with_flags(&route.source_regex, flags).map_err(|e| {
                        RouterError::BadRegex {
                            source: route.source_regex.clone(),
                            error: e.to_string(),
                        }
                    })?;
                    let compiled = |list: &[Condition]| {
                        list.iter()
                            .cloned()
                            .map(|c| {
                                if config.like_next_start {
                                    conditions::Compiled::like_next_start(c)
                                } else {
                                    conditions::Compiled::new(c)
                                }
                            })
                            .collect()
                    };
                    Ok(Compiled {
                        has: compiled(&route.has),
                        missing: compiled(&route.missing),
                        route,
                        regex,
                    })
                })
                .collect()
        };
        let mut middleware = compile(routes.middleware_matchers, "")?;
        for matcher in &mut middleware {
            let of = |list: &[Condition]| {
                let list = list.iter().cloned();
                list.map(conditions::Compiled::of_middleware).collect()
            };
            matcher.has = of(&matcher.route.has);
            matcher.missing = of(&matcher.route.missing);
        }
        Ok(Self {
            middleware,
            build_id: config.build_id,
            base_path: config.base_path,
            pathnames: config.pathnames,
            like_next_start: config.like_next_start,
            home_slash: if config.trailing_slash { "/" } else { "" },
            adds_slash: config.trailing_slash && !config.skips_url_normalize,
            param_origins: compile_all(&config.param_origins)?,
            files: config.files,
            hidden: config.hidden,
            prerendered: config.prerendered,
            i18n: config.i18n.filter(|_| config.like_next_start),
            owners: config.owners,
            asset_data: asset_data(&config.asset_prefix, flags)?,
            normalize_next_data: routes.should_normalize_next_data,
            before_middleware: compile(routes.before_middleware, flags)?,
            // `next start` never looks at the case there (`before_files_rewrite` in `filesystem.ts`).
            before_files: compile(
                routes.before_files,
                if config.like_next_start { "i" } else { flags },
            )?,
            after_files: compile(routes.after_files, flags)?,
            dynamic_routes: compile(routes.dynamic_routes, dynamic_flags)?,
            on_match: compile(routes.on_match, flags)?,
            fallback: compile(routes.fallback, flags)?,
        })
    }
}
