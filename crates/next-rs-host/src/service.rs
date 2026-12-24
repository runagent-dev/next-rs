//! What to do with one request.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};

use http::uri::PathAndQuery;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use next_rs_protocol::{Kind, Manifest, Output, Prerender};
use next_rs_router::{Resolution, Router, Target};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

use crate::body::{self, Body, Error};
use crate::forwarded::{self, Network};
use crate::headers::{INVOKE, NO_STORE, cookie, remove_internal, text};
use crate::proxy::Proxy;
use crate::{compress, files, rsc};

/// `getCacheControlHeader` for a page that no timer revalidates.
const ONE_YEAR: &str = "s-maxage=31536000";
const DRAFT_COOKIE: &str = "__prerender_bypass";
const TAGS: &str = "x-next-cache-tags";
/// `setVaryHeader` (`base-server.ts`).
const VARY_RSC: &str =
    "rsc, next-router-state-tree, next-router-prefetch, next-router-segment-prefetch";
const NEXT_URL: &str = "next-url";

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
    trusted: Vec<Network>,
    /// Of `request.url`.
    authority: String,
    port: u16,
}

/// How the worker should answer.
struct Invoke<'a> {
    run: &'a Path,
    status: Option<StatusCode>,
    headers: HeaderMap,
    /// The query after rewrites, when they changed it.
    query: Option<Vec<(String, String)>>,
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
}

impl Service {
    pub fn new(
        manifest: Manifest,
        router: Router,
        proxy: Proxy,
        revalidated: Revalidated,
        trusted: Vec<Network>,
        hostname: &str,
        port: u16,
    ) -> Self {
        let error_pages = ["/_error", "/_not-found"]
            .iter()
            .flat_map(|page| [page.to_string(), format!("{page}.rsc")])
            .map(|page| manifest.base_path.clone() + &page)
            .collect();
        Self {
            manifest,
            error_pages,
            router,
            proxy,
            revalidated,
            trusted,
            // An IPv6 address needs brackets in a URL (`formatHostname`).
            authority: if hostname.contains(':') {
                format!("[{hostname}]:{port}")
            } else {
                format!("{hostname}:{port}")
            },
            port,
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
                let mut message = e.to_string();
                let mut source = e.source();
                while let Some(e) = source {
                    message = format!("{message}: {e}");
                    source = e.source();
                }
                eprintln!("next-rs: {path}: {message}");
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
        remove_internal(request.headers_mut());
        let Some(url) = url_of(&request) else {
            return Ok(plain(StatusCode::BAD_REQUEST, "Bad Request"));
        };
        if let Some(location) = without_repeated_slashes(&request) {
            return redirect(&location, StatusCode::PERMANENT_REDIRECT, &HeaderMap::new());
        }
        forwarded::set(request.headers_mut(), peer, self.port, &self.trusted);

        let resolution = self.router.resolve(&url, request.headers());
        if let Some((location, status)) = &resolution.redirect {
            let status = StatusCode::from_u16(*status)?;
            return redirect(&relative(location, &url), status, &resolution.headers);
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
            let location = with_request_query(location.to_str()?, &url);
            return redirect(
                &location,
                StatusCode::from_u16(status)?,
                &resolution.headers,
            );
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
        let (kind, run, page, bypass_for) = match output {
            Output::Static {
                file,
                content_type,
                immutable,
                headers: extra,
            } => {
                if !readable {
                    let mut response = method_not_allowed();
                    extend(response.headers_mut(), &resolution.headers);
                    return Ok(response);
                }
                let (method, headers) = (request.method(), request.headers());
                let mut response =
                    files::send(method, headers, file, content_type, *immutable).await?;
                let own = response.headers_mut();
                if !resolution.headers.contains_key(header::CACHE_CONTROL) {
                    copy_headers(extra, own)?;
                }
                for (name, value) in &resolution.headers {
                    // `next start` keeps its own rule for files with a hash in the name.
                    if !(*immutable && name == header::CACHE_CONTROL) {
                        own.insert(name, value.clone());
                    }
                }
                return Ok(response);
            }
            Output::Function { kind, run } => (*kind, Some(run), None, &[][..]),
            Output::Prerender {
                kind,
                run,
                page,
                bypass_for,
                ..
            } => (*kind, run.as_ref(), page.as_ref(), bypass_for.as_slice()),
        };

        let is_rsc = rsc::is_rsc(request.headers());
        // Before `vary`, which can remove a header that the hash covers.
        if is_rsc
            && self.manifest.validate_rsc
            && let Some(location) = rsc::wrong_param(url, request.headers())
        {
            return temporary(&location, &resolution.headers);
        }
        let mut headers = resolution.headers.clone();
        self.vary(url, kind, is_rsc, &mut headers, request.headers_mut());
        let may_be_action = rsc::may_be_action(request.method(), request.headers());
        let must_run =
            may_be_action || next_rs_router::any_matches(bypass_for, url, request.headers());
        let is_prerender = matches!(output, Output::Prerender { .. });
        let read_only = matches!(output, Output::Prerender { read_only, .. } if *read_only);
        if read_only && !readable && !may_be_action {
            let mut response = method_not_allowed();
            extend(response.headers_mut(), &headers);
            return Ok(response);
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
                || (readable && !must_run && self.is_current(page, request.headers())))
        {
            let page = Page {
                prerender: page,
                status,
                cached: run.is_some(),
                config_headers: &resolution.headers,
            };
            return self.page(page, &request).await;
        }
        let Some(run) = run else {
            return Ok(method_not_allowed());
        };
        let invoke = Invoke {
            run,
            status,
            headers,
            query: rewritten_query(url, target),
            names_route: (is_prerender || name.contains('['))
                && request.uri().path().contains("/_next/data/"),
        };
        self.invoke(request, invoke).await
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
        match self.manifest.outputs.get(pathname)? {
            Output::Prerender { page, .. } => page.as_ref(),
            _ => None,
        }
    }

    /// Whether the build's version still answers: no draft mode, and nothing revalidated it.
    fn is_current(&self, page: &Prerender, headers: &HeaderMap) -> bool {
        if page.bypass_token.is_some()
            && cookie(headers, DRAFT_COOKIE) == page.bypass_token.as_deref()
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

    /// Sends a prerender as `sendRenderResult` does (`server/send-payload.ts`).
    async fn page(
        &self,
        Page {
            prerender: page,
            status,
            cached,
            config_headers,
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
        request: Request<Incoming>,
        config_headers: &HeaderMap,
    ) -> Result<Response<Body>, Error> {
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
        if path == format!("{}/_next/image", self.manifest.base_path) {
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
        let (run, page, is_app) = match &self.manifest.not_found {
            Output::Function { run, kind } => (Some(run), None, kind.is_app()),
            Output::Prerender {
                run, page, kind, ..
            } => (run.as_ref(), page.as_ref(), kind.is_app()),
            Output::Static { .. } => (None, None, false),
        };
        // The client router wants the RSC data of the page, which only the function makes.
        let is_rsc = rsc::is_rsc(headers);
        if let Some(page) = page
            && !(is_rsc && run.is_some())
        {
            let page = Page {
                prerender: page,
                status: Some(StatusCode::NOT_FOUND),
                cached: run.is_some(),
                config_headers: &config_headers,
            };
            return self.page(page, &request).await;
        }
        let Some(run) = run else {
            return Ok(plain(
                StatusCode::NOT_FOUND,
                "This page could not be found.",
            ));
        };
        if is_app || is_rsc {
            config_headers.append(header::VARY, HeaderValue::from_static(VARY_RSC));
        }
        let invoke = Invoke {
            run,
            status: Some(StatusCode::NOT_FOUND),
            headers: config_headers,
            query: None,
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
            "authority": self.authority,
        });
        // A header holds only ASCII, and routes can have any name.
        let message = utf8_percent_encode(&message.to_string(), NON_ALPHANUMERIC).to_string();
        request
            .headers_mut()
            .insert(INVOKE, HeaderValue::from_str(&message)?);
        // The URL as the client sent it: the handler applies the rewrites itself (`prepare` in
        // `route-module.ts`), and the page shows the address before them.
        let target = original_path(&request);
        let mut response = self.proxy.send(request, target).await?;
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
            if name == header::VARY {
                // The value is a list, and a config header may have set one.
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
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let c = if c == '\\' { '/' } else { c };
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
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
    let is_param = |key: &str| {
        let matches = target.route_matches.as_ref();
        (key.starts_with("nxtP") || key.starts_with("nxtI"))
            && matches.is_some_and(|m| m.contains_key(key) || m.contains_key(&key[4..]))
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

/// Adds the query of the request to a redirect of `next.config` that has its own, as
/// `prepareDestination` does. `@next/routing` keeps only the one of the destination.
fn with_request_query(location: &str, url: &Url) -> String {
    let Some((path, own)) = location.split_once('?') else {
        return location.to_owned();
    };
    let (own, hash) = own
        .split_once('#')
        .map_or((own, None), |(q, h)| (q, Some(h)));
    let own: Vec<_> = url::form_urlencoded::parse(own.as_bytes()).collect();
    let before = url
        .query_pairs()
        .filter(|(key, _)| !own.iter().any(|(k, _)| k == key));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(before)
        .extend_pairs(&own)
        .finish();
    let hash = hash.map_or_default(|h| format!("#{h}"));
    format!("{path}?{query}{hash}")
}

/// `location` as a path when it is on the same site, because we may not know our public address.
fn relative(location: &Url, url: &Url) -> String {
    if location.origin() == url.origin() {
        location[url::Position::BeforePath..].to_owned()
    } else {
        location.to_string()
    }
}

/// A redirect with the address as its body, as `next start` sends it.
fn redirect(
    location: &str,
    status: StatusCode,
    config_headers: &HeaderMap,
) -> Result<Response<Body>, Error> {
    let mut response = Response::new(body::full(location.to_owned()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.extend(config_headers.clone());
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

fn method_not_allowed() -> Response<Body> {
    let mut response = Response::new(body::full("Method Not Allowed"));
    *response.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    response
}
