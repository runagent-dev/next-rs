//! What to do with one request.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use http::uri::PathAndQuery;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use next_rs_protocol::{Kind, Manifest, Output, Prerender};
use next_rs_router::{Bypass, Condition, Resolution, Router, Target};
use next_rs_supervisor::log;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use tokio::time::Instant;
use url::Url;

use crate::body::{self, BadBody, Body, Error};
use crate::forwarded::{self, Network};
use crate::headers::{INVOKE, NO_STORE, cookie, remove_hop_by_hop, remove_internal, text};
use crate::proxy::Proxy;
use crate::{compress, etag, files, params, rsc};

/// `getCacheControlHeader` for a page that no timer revalidates.
const ONE_YEAR: &str = "s-maxage=31536000";
const DRAFT_COOKIE: &str = "__prerender_bypass";
const TAGS: &str = "x-next-cache-tags";
/// `setVaryHeader` (`base-server.ts`).
const VARY_RSC: &str =
    "rsc, next-router-state-tree, next-router-prefetch, next-router-segment-prefetch";
/// `clearPreviewData` (`server/api-utils/index.ts`)
const FORGET: &str =
    "Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; HttpOnly; Secure; SameSite=None";
const REVALIDATE: &str = "x-prerender-revalidate";
const NEXT_URL: &str = "next-url";
/// `http.maxHeaderSize` of Node, the limit of `next start`.
const MAX_HEADER_SIZE: usize = 16 * 1024;

/// The cache tags that the app revalidated since the build. Prerenders with one of them come from
/// the worker, which knows the newer version.
pub type Revalidated = Arc<RwLock<HashSet<String>>>;

pub struct Service {
    manifest: Manifest,
    /// The outputs that exist only to show an error. As a URL they are "not found".
    error_pages: HashSet<String>,
    router: Router,
    proxy: Proxy,
    revalidated: Revalidated,
    /// For each prerender, the requests that must reach its handler, by the name of the output.
    bypass: HashMap<String, Arc<Bypass>>,
    /// Whether a page file is still the one of the build, by path. See `is_from_build`.
    checked: Mutex<HashMap<PathBuf, bool>>,
    settings: Settings,
}

pub struct Settings {
    pub trusted: Vec<Network>,
    /// The time that a client gets to send a request.
    pub request_timeout: Duration,
    /// Of `request.url`.
    pub authority: String,
    pub port: u16,
}

/// What a header cannot hold; anything outside ASCII comes on top. Routes can have any name.
const ESCAPE: &AsciiSet = &CONTROLS.add(b'%');

/// How the worker should answer.
struct Invoke<'a> {
    run: &'a Path,
    status: Option<StatusCode>,
    headers: HeaderMap,
    /// The query after rewrites, when they changed it.
    query: Option<Vec<(String, String)>>,
    /// The names in `query` whose value is a list, also with one value.
    lists: Vec<String>,
    /// The parameters of the dynamic route.
    params: Option<Result<serde_json::Value, params::NotText>>,
    /// `_next/data` of a dynamic route or a page with `getStaticProps`.
    names_route: bool,
}

/// A page to send, with what the request changes about it.
struct Page<'a> {
    prerender: &'a Prerender,
    status: Option<StatusCode>,
    /// `false` for a page without data, which Next.js sends without cache headers.
    cached: bool,
    config_headers: &'a HeaderMap,
    kind: Kind,
}

impl Service {
    pub fn new(
        manifest: Manifest,
        router: Router,
        proxy: Proxy,
        revalidated: Revalidated,
        settings: Settings,
    ) -> Self {
        // Many outputs share one list.
        let mut lists: Vec<(&[Condition], Arc<Bypass>)> = vec![];
        let mut bypass = HashMap::new();
        for (name, output) in &manifest.outputs {
            let Output::Prerender { bypass_for, .. } = output else {
                continue;
            };
            let known = lists.iter().find(|(list, _)| list == bypass_for);
            let compiled = if let Some((_, compiled)) = known {
                Arc::clone(compiled)
            } else {
                let compiled = Arc::new(Bypass::new(bypass_for));
                lists.push((bypass_for, Arc::clone(&compiled)));
                compiled
            };
            bypass.insert(name.clone(), compiled);
        }
        let error_pages = ["/_error", "/_not-found"]
            .iter()
            .map(|page| manifest.base_path.clone() + page)
            .collect();
        Self {
            manifest,
            error_pages,
            router,
            proxy,
            revalidated,
            bypass,
            checked: Mutex::default(),
            settings,
        }
    }

    /// Answers a request. Never fails: an error is a response, and its details go to the log.
    pub async fn handle(&self, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
        let path = request.uri().path().to_owned();
        let method = request.method().clone();
        let accepts_gzip = compress::accepts_gzip(request.headers());
        match self.answer(request, peer).await {
            Ok(response) if self.manifest.compress => {
                compress::apply(&method, accepts_gzip, response)
            }
            Ok(response) => response,
            Err(e) => {
                let e: &(dyn std::error::Error + 'static) = &*e;
                if let Some(e) = body::causes(e).find_map(|e| e.downcast_ref::<BadBody>()) {
                    // As Node answers it: `server.requestTimeout`, or a request that it cannot read.
                    return closing(match e {
                        BadBody::TooSlow => StatusCode::REQUEST_TIMEOUT,
                        BadBody::Broken(_) => StatusCode::BAD_REQUEST,
                    });
                }
                let causes: Vec<String> = body::causes(e).map(ToString::to_string).collect();
                log::error(format_args!("{path}: {}", causes.join(": ")));
                let status = if e.is::<next_rs_supervisor::Unavailable>() {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::BAD_GATEWAY
                };
                plain(status, status.canonical_reason().unwrap_or_default())
            }
        }
    }

    async fn answer(
        &self,
        mut request: Request<Incoming>,
        peer: SocketAddr,
    ) -> Result<Response<Body>, Error> {
        if header_size(&request) >= MAX_HEADER_SIZE {
            return Ok(closing(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
        }
        // First, so that nothing that a client says can remove what we add.
        remove_hop_by_hop(request.headers_mut());
        remove_internal(request.headers_mut());
        let Some(url) = url_of(&request) else {
            return Ok(plain(StatusCode::BAD_REQUEST, "Bad Request"));
        };
        if let Some(location) = without_repeated_slashes(&request) {
            return redirect(&location, StatusCode::PERMANENT_REDIRECT);
        }
        forwarded::distrust(request.headers_mut(), peer, &self.settings.trusted);
        // The rules of next.config see the headers as they came.
        let is_revalidation = self.manifest.preview_id.is_some()
            && text(request.headers(), REVALIDATE) == self.manifest.preview_id.as_deref();
        let resolution = if is_revalidation {
            // `res.revalidate()` names a page. In `next start` no rule applies to its request, and only
            // the server and the app know the ID.
            Resolution {
                target: self.router.page(&url, request.headers()),
                ..Resolution::default()
            }
        } else {
            self.router.resolve(&url, request.headers())
        };
        forwarded::set(request.headers_mut(), peer, self.settings.port);
        if let Some((location, status)) = &resolution.redirect {
            let status = StatusCode::from_u16(*status)?;
            return redirect(&relative(location, &url), status);
        }
        if let Some(external) = &resolution.external_rewrite {
            // `next-rs build` refuses such an app (BLD-3).
            return Err(
                format!("rewrites to another server ({external}) are not supported").into(),
            );
        }
        if let Some(target) = &resolution.target
            && let Some((name, output)) = self.manifest.output(&target.pathname)
            && !self.error_pages.contains(name)
        {
            return self
                .output(request, &url, &resolution, target, (name, output))
                .await;
        }
        if let (Some(status), Some(location)) =
            (resolution.status, resolution.headers.get(header::LOCATION))
        {
            return redirect(location.to_str()?, StatusCode::from_u16(status)?);
        }
        self.not_found(request, &resolution.headers).await
    }

    async fn output(
        &self,
        mut request: Request<Incoming>,
        url: &Url,
        resolution: &Resolution,
        target: &Target,
        (name, output): (&str, &Output),
    ) -> Result<Response<Body>, Error> {
        let status = resolution.status.map(StatusCode::from_u16).transpose()?;
        let readable = matches!(*request.method(), Method::GET | Method::HEAD);
        let (kind, run, page, route) = match output {
            Output::Static {
                file,
                content_type,
                immutable,
                headers: extra,
            } => {
                let headers = &resolution.headers;
                return self
                    .file(&request, headers, (file, content_type, *immutable, extra))
                    .await;
            }
            Output::Function { kind, run } => (*kind, Some(run), None, None),
            Output::Prerender {
                kind,
                run,
                page,
                route,
                ..
            } => (*kind, run.as_ref(), page.as_ref(), route.as_deref()),
        };

        // Before `vary`, which can remove a header that the hash covers. Only the header counts here, not
        // a path that ends in `.rsc`.
        if rsc::is_rsc(request.headers())
            && self.manifest.validate_rsc
            && let Some(location) = rsc::wrong_param(url, request.headers())
        {
            return temporary(&location, &resolution.headers);
        }
        rsc::mark(kind, &mut request);
        let is_rsc = rsc::is_rsc(request.headers());
        let mut headers = resolution.headers.clone();
        self.vary(url, kind, is_rsc, &mut headers, request.headers_mut());
        let may_be_action = rsc::may_be_action(request.method(), request.headers());
        let bypass = self.bypass.get(name);
        let must_run = may_be_action || bypass.is_some_and(|b| b.matches(url, request.headers()));
        let route = route.unwrap_or(name);
        let is_data = request.uri().path().contains("/_next/data/");
        let read_only = matches!(output, Output::Prerender { read_only, .. } if *read_only);
        if read_only && !readable && !may_be_action {
            let mut response = method_not_allowed();
            extend(response.headers_mut(), &headers);
            return Ok(response);
        }
        if request.method() == Method::OPTIONS && matches!(kind, Kind::AppPage | Kind::Pages) {
            return Ok(no_options(&headers));
        }
        // A page has data for RSC requests; the prerender of a route handler does not.
        let variant = if is_rsc && kind == Kind::AppPage && page.is_some() {
            rsc::output(name, &self.manifest.base_path, request.headers())
                .and_then(|data| self.prerender(&data))
        } else {
            page
        };
        // Without a function, the page of the build is the only answer.
        if let Some(page) = variant
            && (run.is_none()
                || (readable
                    && !must_run
                    && self.is_current(page, request.headers())
                    && self.is_from_build(page).await))
        {
            let page = Page {
                prerender: page,
                status,
                cached: run.is_some(),
                config_headers: &resolution.headers,
                kind,
            };
            return self.page(page, &request).await;
        }
        let Some(run) = run else {
            return Ok(method_not_allowed());
        };
        let revalidates = request.headers().contains_key(REVALIDATE);
        let query = rewritten_query(url, target);
        let lists = target.lists.iter();
        let lists = lists.filter(|name| query.iter().flatten().any(|(k, _)| k == *name));
        let invoke = Invoke {
            run,
            status,
            headers,
            lists: lists.cloned().collect(),
            query,
            params: self.params(route, &target.url_pathname),
            names_route: is_data && route.contains('['),
        };
        let names_route = invoke.names_route;
        let mut response = self.invoke(request, invoke).await?;
        if revalidates {
            self.replaced(name, response.headers());
        }
        if names_route
            && response.status() == StatusCode::NOT_FOUND
            && let Ok(page) = HeaderValue::from_str(self.page_of(route))
        {
            // The page for "not found" does not know it.
            let headers = response.headers_mut();
            headers.entry("x-nextjs-matched-path").or_insert(page);
        }
        Ok(response)
    }

    /// Sends a static file: its path, its type, whether its name has a hash, and its own headers.
    async fn file(
        &self,
        request: &Request<Incoming>,
        config_headers: &HeaderMap,
        (file, content_type, immutable, extra): (&Path, &str, bool, &BTreeMap<String, Vec<String>>),
    ) -> Result<Response<Body>, Error> {
        let (method, headers) = (request.method(), request.headers());
        if !matches!(*method, Method::GET | Method::HEAD) {
            let mut response = method_not_allowed();
            extend(response.headers_mut(), config_headers);
            return Ok(response);
        }
        let etags = self.manifest.etags;
        let mut response =
            files::send(method, headers, file, content_type, immutable, etags).await?;
        let own = response.headers_mut();
        if !config_headers.contains_key(header::CACHE_CONTROL) {
            copy_headers(extra, own)?;
        }
        for (name, value) in config_headers {
            // `next start` keeps its own rule for files with a hash in the name.
            if name == header::SET_COOKIE {
                own.append(name, value.clone());
            } else if !(immutable && name == header::CACHE_CONTROL) {
                own.insert(name, value.clone());
            }
        }
        Ok(response)
    }

    /// A pathname without the base path and without the address of `_next/data`.
    fn page_of<'a>(&self, pathname: &'a str) -> &'a str {
        let path = pathname
            .strip_prefix(&self.manifest.base_path)
            .unwrap_or(pathname);
        path.strip_prefix("/_next/data/")
            .and_then(|rest| rest.strip_prefix(&self.manifest.build_id))
            .and_then(|rest| rest.strip_suffix(".json"))
            .unwrap_or(path)
    }

    /// The parameters that the path gives a dynamic route. The handler can find them itself, but not
    /// for every path that a rewrite leads to.
    fn params(
        &self,
        route: &str,
        path: &str,
    ) -> Option<Result<serde_json::Value, params::NotText>> {
        params::of(self.page_of(route), self.page_of(path))
    }

    /// `setVaryHeader` (`base-server.ts`). The handlers leave it to the server.
    fn vary(
        &self,
        url: &Url,
        kind: Kind,
        is_rsc: bool,
        response: &mut HeaderMap,
        request: &mut HeaderMap,
    ) {
        if kind.is_app() && self.router.could_be_intercepted(url) {
            let vary = format!("{VARY_RSC}, {NEXT_URL}");
            if let Ok(vary) = HeaderValue::from_str(&vary) {
                response.append(header::VARY, vary);
            }
            return;
        }
        if kind.is_app() || is_rsc {
            response.append(header::VARY, HeaderValue::from_static(VARY_RSC));
        }
        request.remove(NEXT_URL);
    }

    fn prerender(&self, pathname: &str) -> Option<&Prerender> {
        match self.manifest.data.get(pathname)? {
            Output::Prerender { page, .. } => page.as_ref(),
            _ => None,
        }
    }

    /// Whether the build's version still answers: no draft mode, and nothing revalidated it.
    fn is_current(&self, page: &Prerender, headers: &HeaderMap) -> bool {
        // Draft mode, or `res.revalidate()` in an API route.
        let token = page.bypass_token.as_deref();
        if token.is_some()
            && (cookie(headers, DRAFT_COOKIE) == token || text(headers, REVALIDATE) == token)
        {
            return false;
        }
        let revalidated = self
            .revalidated
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        revalidated.is_empty()
            || !page
                .headers
                .get(TAGS)
                .into_iter()
                .flatten()
                .flat_map(|tags| tags.split(','))
                .any(|tag| revalidated.contains(tag))
    }

    /// The worker made a page again because an API route asked for it. The page has no cache tag that
    /// could say so, and its HTML and its data changed together.
    fn replaced(&self, name: &str, headers: &HeaderMap) {
        if text(headers, "x-nextjs-cache") != Some("REVALIDATED") {
            return;
        }
        let base = &self.manifest.base_path;
        let page = self.page_of(name);
        let file = if page.is_empty() || page == "/" {
            "/index"
        } else {
            page
        };
        let data = format!("{base}/_next/data/{}{file}.json", self.manifest.build_id);
        let html = [format!("{base}{page}"), data];
        let outputs = &self.manifest.outputs;
        let html = html.iter().filter_map(|name| outputs.get(name));
        // Of the App Router: the whole data, and its segments.
        let (whole, segments) = (
            format!("{base}{file}.rsc"),
            format!("{base}{file}.segments/"),
        );
        let data = &self.manifest.data;
        let segments = data
            .range(segments.clone()..)
            .take_while(|(name, _)| name.starts_with(&segments));
        let rsc = data.get(&whole).into_iter().chain(segments.map(|(_, o)| o));
        let mut checked = self.checked.lock().unwrap_or_else(PoisonError::into_inner);
        for output in html.chain(rsc) {
            if let Output::Prerender {
                page: Some(page), ..
            } = output
            {
                checked.insert(page.file.clone(), false);
            }
        }
    }

    /// Whether the file is still the one that the build wrote. An earlier run of the server may have
    /// revalidated the page: the worker then wrote the new version to the same file, and its status
    /// and headers to another, which the worker reads. While this server runs, `is_current` says
    /// it, so one look is enough.
    async fn is_from_build(&self, page: &Prerender) -> bool {
        let Some(hash) = &page.hash else {
            return true;
        };
        let known = |checked: &HashMap<PathBuf, bool>| checked.get(&page.file).copied();
        if let Some(known) = known(&self.checked.lock().unwrap_or_else(PoisonError::into_inner)) {
            return known;
        }
        let same = tokio::fs::read(&page.file)
            .await
            .is_ok_and(|content| etag::generate(&content) == *hash);
        let mut checked = self.checked.lock().unwrap_or_else(PoisonError::into_inner);
        checked.insert(page.file.clone(), same);
        same
    }

    /// Sends a prerender as `sendRenderResult` does (`server/send-payload.ts`).
    async fn page(
        &self,
        Page {
            prerender: page,
            status,
            cached,
            config_headers,
            kind,
        }: Page<'_>,
        request: &Request<Incoming>,
    ) -> Result<Response<Body>, Error> {
        let mut response = Response::new(body::empty());
        *response.status_mut() = match status {
            Some(status) => status,
            None => StatusCode::from_u16(page.status)?,
        };
        let headers = response.headers_mut();
        headers.extend(config_headers.clone());
        copy_headers(&page.headers, headers)?;
        if kind == Kind::AppRoute {
            // `sendResponse` keeps what is set already, except of the headers that can have more values.
            for (name, value) in config_headers {
                if *name != header::VARY && *name != header::SET_COOKIE {
                    headers.insert(name, value.clone());
                }
            }
        }
        if page.bypass_token.is_some() && cookie(request.headers(), DRAFT_COOKIE).is_some() {
            // The cookie is of another build (`tryGetPreviewData`).
            for name in [DRAFT_COOKIE, "__next_preview_data"] {
                let forget = format!("{name}=; {FORGET}");
                headers.append(header::SET_COOKIE, HeaderValue::from_str(&forget)?);
            }
        }
        if cached {
            headers.insert("x-nextjs-cache", HeaderValue::from_static("HIT"));
            headers
                .entry(header::CACHE_CONTROL)
                .or_insert(HeaderValue::from_static(ONE_YEAR));
        }
        let is_html = headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/html"));
        if is_html && self.manifest.powered_by_header {
            headers.insert("x-powered-by", HeaderValue::from_static("Next.js"));
        }
        if let Some(etag) = &page.etag {
            headers.insert(header::ETAG, HeaderValue::from_str(etag)?);
            if files::not_modified(request.headers(), Some(etag), None) {
                headers.remove(header::CONTENT_TYPE);
                *response.status_mut() = StatusCode::NOT_MODIFIED;
                return Ok(response);
            }
        }
        let content = tokio::fs::read(&page.file).await?;
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(content.len()));
        if request.method() != Method::HEAD {
            *response.body_mut() = body::full(content);
        }
        Ok(response)
    }

    /// `router-server.ts`, at the end of `handleRequest`.
    async fn not_found(
        &self,
        mut request: Request<Incoming>,
        config_headers: &HeaderMap,
    ) -> Result<Response<Body>, Error> {
        if let Output::Function { kind, .. } | Output::Prerender { kind, .. } =
            &self.manifest.not_found
        {
            rsc::mark(*kind, &mut request);
        }
        let headers = request.headers();
        let path = request.uri().path();
        let within = |prefix: &str| path.strip_prefix(prefix).filter(|p| p.starts_with('/'));
        let is_asset = [&self.manifest.base_path, &self.manifest.asset_prefix]
            .into_iter()
            .filter_map(|prefix| within(prefix))
            .chain([path])
            .any(|path| path.starts_with("/_next/static/"));
        let mut config_headers = config_headers.clone();
        config_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        // What a browser asks for to fill in a page, not to show one.
        let is_part = matches!(
            text(headers, "sec-fetch-dest"),
            Some(dest) if !matches!(dest, "document" | "iframe" | "frame" | "embed" | "object" | "empty")
        );
        if self.manifest.images && path == format!("{}/_next/image", self.manifest.base_path) {
            return Ok(plain(
                StatusCode::NOT_IMPLEMENTED,
                "next-rs does not optimize images yet. Set images.unoptimized in next.config.",
            ));
        }
        if is_asset || is_part {
            let mut response = plain(StatusCode::NOT_FOUND, "Not Found");
            extend(response.headers_mut(), &config_headers);
            return Ok(response);
        }
        let (run, page, kind) = match &self.manifest.not_found {
            Output::Function { run, kind } => (Some(run), None, *kind),
            Output::Prerender {
                run, page, kind, ..
            } => (run.as_ref(), page.as_ref(), *kind),
            Output::Static { .. } => (None, None, Kind::Pages),
        };
        // The client router wants the RSC data of the page, which only the function makes.
        let is_rsc = rsc::is_rsc(headers);
        // The not-found page can have a Server Action too, for example in the layout.
        let must_run = is_rsc || rsc::may_be_action(request.method(), headers);
        if let Some(page) = page
            && (run.is_none()
                || (!must_run && self.is_current(page, headers) && self.is_from_build(page).await))
        {
            let page = Page {
                prerender: page,
                status: Some(StatusCode::NOT_FOUND),
                cached: run.is_some(),
                config_headers: &config_headers,
                kind,
            };
            return self.page(page, &request).await;
        }
        let Some(run) = run else {
            return Ok(plain(
                StatusCode::NOT_FOUND,
                "This page could not be found.",
            ));
        };
        if kind.is_app() || is_rsc {
            config_headers.append(header::VARY, HeaderValue::from_static(VARY_RSC));
        }
        let invoke = Invoke {
            run,
            status: Some(StatusCode::NOT_FOUND),
            headers: config_headers,
            query: None,
            lists: vec![],
            params: None,
            names_route: false,
        };
        self.invoke(request, invoke).await
    }

    async fn invoke(
        &self,
        mut request: Request<Incoming>,
        invoke: Invoke<'_>,
    ) -> Result<Response<Body>, Error> {
        if invoke.names_route {
            // Makes the handler name its route, for the client router. The client's own copy of
            // the header is gone.
            request
                .headers_mut()
                .insert("x-nextjs-data", HeaderValue::from_static("1"));
        }
        let headers: Vec<(&str, String)> = invoke
            .headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let message = serde_json::json!({
            "run": invoke.run,
            "status": invoke.status.map(|s| s.as_u16()),
            "headers": headers,
            "query": invoke.query,
            "lists": invoke.lists,
            // `false`: they cannot be decoded.
            "params": invoke.params.map(|p| p.unwrap_or(false.into())),
            "authority": self.settings.authority,
        });
        let message = utf8_percent_encode(&message.to_string(), ESCAPE).to_string();
        request
            .headers_mut()
            .insert(INVOKE, HeaderValue::from_str(&message)?);
        // The URL as the client sent it: the handler applies the rewrites itself (`prepare` in
        // `route-module.ts`), and the page shows the address before them.
        let target = original_path(&request);
        let deadline = Instant::now() + self.settings.request_timeout;
        let mut response = self.proxy.send(request, target, deadline).await?;
        // For us and other hosts, not for the client.
        response.headers_mut().remove(TAGS);
        Ok(response)
    }
}

/// Adds headers without those that the response has already, except for lists.
fn extend(own: &mut HeaderMap, more: &HeaderMap) {
    for name in more.keys() {
        if name == header::VARY || name == header::SET_COOKIE || !own.contains_key(name) {
            for value in more.get_all(name) {
                own.append(name, value.clone());
            }
        }
    }
}

fn copy_headers(from: &BTreeMap<String, Vec<String>>, to: &mut HeaderMap) -> Result<(), Error> {
    for (name, values) in from {
        if name == TAGS {
            continue;
        }
        let name = HeaderName::from_bytes(name.as_bytes())?;
        for (i, value) in values.iter().enumerate() {
            let value = HeaderValue::from_str(value)?;
            if name == header::VARY || name == header::LINK {
                // The value is a list, and a config header may have set one. React makes a `link` for
                // fonts and images, which `app-page-runtime` appends.
                to.append(&name, value);
            } else if i == 0 && name != header::SET_COOKIE {
                to.insert(&name, value);
            } else {
                to.append(&name, value);
            }
        }
    }
    Ok(())
}

/// The URL as the router needs it. `None` when the request has no usable host or path.
fn url_of(request: &Request<Incoming>) -> Option<Url> {
    let host = match request.headers().get(header::HOST) {
        Some(host) => host.to_str().ok()?,
        // HTTP/1.0 has no Host header.
        None => "localhost",
    };
    // A host is only a name and a port: nothing that could change the path.
    if host.is_empty() || host.contains(['/', '\\', '?', '#', '@', ' ']) {
        return None;
    }
    Url::parse(&format!("http://{host}{}", original_path(request))).ok()
}

fn original_path(request: &Request<Incoming>) -> PathAndQuery {
    request
        .uri()
        .path_and_query()
        .cloned()
        .unwrap_or(PathAndQuery::from_static("/"))
}

/// `normalizeRepeatedSlashes` (`shared/lib/utils.ts`), which `base-server.ts` applies first.
fn without_repeated_slashes(request: &Request<Incoming>) -> Option<String> {
    let path = request.uri().path();
    if !path.contains("//") && !path.contains('\\') {
        return None;
    }
    let mut out = next_rs_router::without_repeated_slashes(path);
    if let Some(query) = request.uri().query() {
        out.push('?');
        out.push_str(query);
    }
    Some(out)
}

/// The query for the handler when a rewrite changed it, without the parameters that the router adds
/// for the dynamic route. The handler can apply rewrites itself, but it then also reports the
/// parameters of the rewrite's own pattern.
fn rewritten_query(url: &Url, target: &Target) -> Option<Vec<(String, String)>> {
    // `filterInternalQuery` (`server/server-utils.ts`), also for what a client sent: the handler takes
    // such a parameter for that of the route, and would then answer for another path.
    let is_param = |key: &str| {
        key == "nextInternalLocale"
            || ["nxtP", "nxtI"].iter().any(|prefix| {
                key.strip_prefix(prefix)
                    .is_some_and(|rest| !rest.is_empty())
            })
    };
    let query: Vec<_> = target
        .url
        .query_pairs()
        .filter(|(key, _)| !is_param(key))
        .collect();
    let same = target.url_pathname == url.path() && query.iter().cloned().eq(url.query_pairs());
    (!same).then(|| {
        query
            .into_iter()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    })
}

/// `location` as a path when it is on the same site, because we may not know our public address.
fn relative(location: &Url, url: &Url) -> String {
    if location.origin() == url.origin() {
        location[url::Position::BeforePath..].to_owned()
    } else {
        location.to_string()
    }
}

/// A redirect with the address as its body, as `next start` sends it. The headers of next.config do
/// not go with it (`resolve-routes.ts`).
fn redirect(location: &str, status: StatusCode) -> Result<Response<Body>, Error> {
    let mut response = Response::new(body::full(location.to_owned()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, HeaderValue::from_str(location)?);
    if status == StatusCode::PERMANENT_REDIRECT {
        // Old browsers do not know 308.
        headers.insert(
            header::REFRESH,
            HeaderValue::from_str(&format!("0;url={location}"))?,
        );
    }
    Ok(response)
}

fn temporary(location: &str, config_headers: &HeaderMap) -> Result<Response<Body>, Error> {
    let mut response = Response::new(body::empty());
    *response.status_mut() = StatusCode::TEMPORARY_REDIRECT;
    extend(response.headers_mut(), config_headers);
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_str(location)?);
    Ok(response)
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(body::full(text));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// What Node counts against its `maxHeaderSize`: the URL, the names and the values.
fn header_size(request: &Request<Incoming>) -> usize {
    let headers = request.headers().iter();
    let headers = headers.map(|(name, value)| name.as_str().len() + value.len());
    original_path(request).as_str().len() + headers.sum::<usize>()
}

/// An answer to a request that we do not read to its end, so the connection cannot serve another.
fn closing(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(body::empty());
    *response.status_mut() = status;
    let close = HeaderValue::from_static("close");
    response.headers_mut().insert(header::CONNECTION, close);
    response
}

/// `base-server.ts`: only a route handler can answer OPTIONS.
fn no_options(config_headers: &HeaderMap) -> Response<Body> {
    let mut response = Response::new(body::empty());
    *response.status_mut() = StatusCode::BAD_REQUEST;
    extend(response.headers_mut(), config_headers);
    response
}

fn method_not_allowed() -> Response<Body> {
    let mut response = Response::new(body::full("Method Not Allowed"));
    *response.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    response
}
