//! What to do with one request.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http::uri::PathAndQuery;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use next_rs_image::{Checked, Params};
use next_rs_protocol::{Kind, Manifest, Output, Prerender};
use next_rs_router::{
    Bypass, Condition, Locale, REWRITTEN_PATH, REWRITTEN_QUERY, Resolution, Router, Step, Target,
};
use next_rs_supervisor::log;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use url::Url;

use crate::body::{self, BadBody, Body, Error, RequestBody};
use crate::explain::{Address, Entry, Explained, Question, is_question};
use crate::external::External;
use crate::forwarded::{self, Network};
use crate::headers::{
    INVOKE, NO_STORE, PREFETCH, cookie, remove_hop_by_hop, remove_internal, text,
};
use crate::images::{self, Failure, Images, Load};
use crate::middleware::{self, KeepsCookies, Turn};
use crate::proxy::Proxy;
use crate::{compress, etag, explain, files, params, rsc};

/// `getCacheControlHeader` for a page that no timer revalidates.
const ONE_YEAR: &str = "s-maxage=31536000";
const DRAFT_COOKIE: &str = "__prerender_bypass";
const TAGS: &str = "x-next-cache-tags";
/// `setVaryHeader` (`base-server.ts`).
pub const VARY_RSC: &str =
    "rsc, next-router-state-tree, next-router-prefetch, next-router-segment-prefetch";
/// `clearPreviewData` (`server/api-utils/index.ts`)
const FORGET: &str =
    "Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; HttpOnly; Secure; SameSite=None";
const REVALIDATE: &str = "x-prerender-revalidate";
const NEXT_URL: &str = "next-url";
/// Says that a request is for the data of a page.
const DATA: &str = "x-nextjs-data";
/// `http.maxHeaderSize` of Node, the limit of `next start`.
const MAX_HEADER_SIZE: usize = 16 * 1024;

/// The cache tags that the app revalidated since the build. Prerenders with one of them come from
/// the worker, which knows the newer version.
pub type Revalidated = Arc<RwLock<HashSet<String>>>;

pub struct Service {
    pub(crate) manifest: Manifest,
    /// The outputs that exist only to show an error. As a URL they are "not found".
    error_pages: HashSet<String>,
    pub(crate) router: Router,
    pub(crate) proxy: Proxy,
    pub(crate) external: External,
    revalidated: Revalidated,
    /// For each prerender, the requests that must reach its handler, by the name of the output.
    bypass: HashMap<String, Arc<Bypass>>,
    /// What we know about the page files, by path. See `is_from_build`.
    files: Mutex<HashMap<PathBuf, Version>>,
    /// `None` when the app does without our optimizer.
    images: Option<Arc<Images>>,
    pub(crate) settings: Settings,
}

pub struct Settings {
    pub trusted: Vec<Network>,
    /// The time that a client gets to send a request.
    pub request_timeout: Duration,
    /// Of `request.url`.
    pub authority: String,
    pub port: u16,
    /// The folder of the build.
    pub build: PathBuf,
    /// This program, which also makes the images.
    pub program: PathBuf,
    /// How many images all apps of the server make at a time.
    pub image_slots: Option<Arc<Semaphore>>,
}

/// What a header cannot hold; anything outside ASCII comes on top. Routes can have any name.
const ESCAPE: &AsciiSet = &CONTROLS.add(b'%');

/// What a page file has.
enum Version {
    /// What the build wrote. With a timer, it answers until this time.
    Build(Option<SystemTime>),
    /// The worker may write to the file now. Until it is done, this copy of the build's version answers,
    /// for the number of revalidations that run.
    Held(Bytes, usize),
    /// Something newer. The worker answers.
    Newer,
}

impl Version {
    /// Whether the build's version answers.
    fn answers(&self) -> bool {
        match self {
            Self::Build(until) => until.is_none_or(|until| SystemTime::now() < until),
            Self::Held(..) => true,
            Self::Newer => false,
        }
    }
}

/// The files that the worker may write while it makes a page again.
struct Held<'a> {
    service: &'a Service,
    /// Each with whether it is of the page itself, not of a page for errors.
    files: Vec<(PathBuf, bool)>,
    /// Of the answer. `None` when nobody knows how it ended.
    status: Option<StatusCode>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // Without an error, the worker had no use for the pages for errors.
        let failed = self.status.is_none_or(|s| s.as_u16() >= 400);
        let mut files = self.service.lock();
        for (file, is_own) in self.files.drain(..) {
            match files.get_mut(&file) {
                Some(Version::Held(_, count)) if !is_own && !failed && *count > 1 => *count -= 1,
                Some(Version::Held(..)) if !is_own && !failed => drop(files.remove(&file)),
                // Also after a failure: the worker keeps the old page then, and soon tries again.
                _ => drop(files.insert(file, Version::Newer)),
            }
        }
    }
}

/// Who sends a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    Client,
    /// We ourselves, for the source of an image.
    Optimizer,
}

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
    /// Nothing runs: the worker answers with the page for an error (`Resolution::is_refused`).
    is_refused: bool,
}

/// A page to send, with what the request changes about it.
struct Page<'a> {
    prerender: &'a Prerender,
    status: Option<StatusCode>,
    /// `false` for a page without data, which Next.js sends without cache headers.
    cached: bool,
    config_headers: &'a HeaderMap,
    /// Of `Service::vary`.
    vary: Option<HeaderValue>,
    kind: Kind,
}

impl Service {
    pub fn new(
        mut manifest: Manifest,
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
        let images = manifest.images.take().map(|images| {
            let (build, program) = (&settings.build, settings.program.clone());
            let images = Images::new(images, &manifest.base_path, build, program);
            Arc::new(images.sharing(settings.image_slots.clone()))
        });
        let base = &manifest.base_path;
        let locales = manifest.i18n.iter().flat_map(|i18n| &i18n.locales);
        let error_pages = locales
            .map(|locale| format!("{base}/{locale}/_error"))
            .chain(["/_error", "/_not-found"].map(|page| format!("{base}{page}")))
            .collect();
        let silence = manifest.proxy_timeout.map(Duration::from_millis);
        Self {
            external: External::new(silence),
            manifest,
            error_pages,
            router,
            proxy,
            revalidated,
            bypass,
            files: Mutex::default(),
            images,
            settings,
        }
    }

    /// Ends the work that no client waits for.
    pub fn stop(&self) {
        self.proxy.disconnect();
        if let Some(images) = &self.images {
            images.stop();
        }
    }

    /// Answers a request. Never fails: an error is a response, and its details go to the log.
    pub async fn handle(
        self: &Arc<Self>,
        request: Request<Incoming>,
        peer: SocketAddr,
    ) -> Response<Body> {
        let deadline = Instant::now() + self.settings.request_timeout;
        let request = request.map(|body| RequestBody::new(body, deadline));
        let path = request.uri().path().to_owned();
        let method = request.method().clone();
        let coding = compress::Coding::accepted(request.headers());
        match self.answer(request, peer, Asker::Client).await {
            Ok(response) if self.manifest.compress => compress::apply(&method, coding, response),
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
        self: &Arc<Self>,
        mut request: Request<RequestBody>,
        peer: SocketAddr,
        asker: Asker,
    ) -> Result<Response<Body>, Error> {
        if header_size(&request) >= MAX_HEADER_SIZE {
            return Ok(closing(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
        }
        if !request.headers().contains_key(header::HOST) {
            if request.version() == http::Version::HTTP_11 {
                // `requireHostHeader` of Node.
                return Ok(closing(StatusCode::BAD_REQUEST));
            }
            // HTTP/1.0 has none, and the app would see our name for the worker.
            let host = HeaderValue::from_str(&self.settings.authority)?;
            request.headers_mut().insert(header::HOST, host);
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
        explain::pretend(&mut request);
        if self.router.has_middleware() && middleware::is_data(&url, &self.manifest.base_path) {
            // Middleware and the client router then speak of pages, not of data (`setIsNextDataRequest`).
            let one = HeaderValue::from_static("1");
            request.headers_mut().insert(DATA, one);
        }
        // The rules of next.config see the headers as they came.
        let step = if self.is_revalidation(request.headers()) {
            // `res.revalidate()` names a page. In `next start` no rule applies to its request, and only
            // the server and the app know the ID.
            Step::Done(self.router.page(&url, request.headers()))
        } else {
            self.router.start(&url, request.headers())
        };
        // In `next start` the render server sets them, which does not see such a request.
        if !matches!(&step, Step::Done(done) if done.external_rewrite.is_some()) {
            forwarded::set(request.headers_mut(), peer, self.settings.port);
        }
        let (mut request, resolution) = match step {
            Step::Done(resolution) => (request, resolution),
            Step::Middleware(paused) => match self.middleware(request, paused).await? {
                Turn::Answer(response) => return Ok(response),
                Turn::Next(mut request, resolution) => {
                    if resolution.external_rewrite.is_none() {
                        let headers = request.headers_mut();
                        forwarded::set_missing(headers, peer, self.settings.port, self.own_name());
                    }
                    (request, *resolution)
                }
            },
        };
        if let Some(locale) = resolution.locale.clone() {
            request.extensions_mut().insert(locale);
        }
        if resolution.is_refused {
            return self.refuse_list(request, &url).await;
        }
        if let Some((location, status)) = &resolution.redirect {
            let status = StatusCode::from_u16(*status)?;
            return redirect(&relative(location, &url), status);
        }
        if let Some(explained) = self.explain_others(&request, &resolution) {
            return Ok(explained.into_answer());
        }
        if let Some(url) = &resolution.external_rewrite {
            // The headers of next.config do not go with it (`resolve-routes.ts`), only what the client
            // router needs and the cookies of middleware.
            let own = for_external(&resolution.headers, request.extensions().get());
            return self.external.send(request, url, own).await;
        }
        if let Some(target) = &resolution.target
            && let Some((name, output)) = self.manifest.output(&target.pathname)
            && !self.error_pages.contains(name)
        {
            if let (Output::Image, Some(images)) = (output, &self.images) {
                if asker == Asker::Optimizer {
                    // Through a rewrite: `Rules::source` sees only the address before it.
                    return Ok(plain(StatusCode::LOOP_DETECTED, "Loop Detected"));
                }
                let query: Vec<_> = target.url.query_pairs().into_owned().collect();
                let (method, headers) = (request.method(), request.headers());
                let load = |params: &Params| self.load(method, params.source.clone(), peer);
                let rules = &resolution.headers;
                return Ok(images.answer(method, headers, &query, rules, load).await);
            }
            return self
                .output(request, &url, &resolution, target, (name, output))
                .await;
        }
        if let (Some(status), Some(location)) =
            (resolution.status, resolution.headers.get(header::LOCATION))
        {
            return redirect(location.to_str()?, StatusCode::from_u16(status)?);
        }
        if let Some(response) = self.unknown(&resolution, &url, request.headers()) {
            return response;
        }
        let mut headers = resolution.headers;
        if let Some(route) = &resolution.no_fallback
            && middleware::is_data(&url, &self.manifest.base_path)
        {
            self.name_route(route, &mut headers);
            if self.manifest.i18n.is_some() {
                // The page took the locale out of the address, which then is no longer one of data
                // (`prepare` in `route-module.ts`).
                *request.uri_mut() = self.page_name(url.path()).parse()?;
            }
        }
        self.not_found(request, &headers).await
    }

    /// A rule of next.config has a place for one value, and the client repeats the parameter. `next start` cannot
    /// fill it (`safeCompile`), and answers with the page for 500.
    async fn refuse_list(
        &self,
        request: Request<RequestBody>,
        url: &Url,
    ) -> Result<Response<Body>, Error> {
        if let Some(location) = self.wrong_param_of_error(url, request.headers()) {
            return location;
        }
        let invoke = Invoke {
            run: Path::new(""),
            status: None,
            headers: HeaderMap::new(),
            query: None,
            lists: vec![],
            params: None,
            names_route: false,
            is_refused: true,
        };
        let is_rsc = rsc::is_rsc(request.headers());
        let mut response = self.invoke(request, invoke).await?;
        if is_rsc && self.manifest.error.run.is_some() {
            let vary = HeaderValue::from_static(VARY_RSC);
            response.headers_mut().append(header::VARY, vary);
        }
        Ok(response)
    }

    /// Whether the app folder has the page for "not found". `next start` looks for it without the base
    /// path, and then does not find it.
    fn has_app_not_found(&self) -> bool {
        let not_found = &self.manifest.not_found;
        matches!(not_found, Output::Function { kind, .. } | Output::Prerender { kind, .. } if kind.is_app())
    }

    /// Gets the source of an image: `fetchExternalImage`, or `fetchInternalImage` with the redirects that
    /// the app answers with.
    fn load(self: &Arc<Self>, method: &Method, source: Checked, peer: SocketAddr) -> Load {
        let service = Arc::clone(self);
        let method = match *method {
            Method::HEAD => Method::GET,
            ref other => other.clone(),
        };
        Box::new(move || {
            Box::pin(async move {
                let Some(images) = &service.images else {
                    return Err(Failure::Broken("the app has no optimizer".into()));
                };
                let rules = images.rules();
                let settings = rules.settings();
                let (mut source, mut left) = (source, settings.maximum_redirects);
                loop {
                    if source.is_absolute {
                        let (href, memory) = (&source.href, &images.remote);
                        return images::fetch(href, settings, left, memory).await;
                    }
                    let request = service.ask_self(&method, &source.href)?;
                    let answer = service.answer(request, peer, Asker::Optimizer);
                    let answer = images::answered(answer).await;
                    let answer = answer.map_err(|e| images::own_error(&source.href, &*e))?;
                    let Some(to) = images::moved(&answer) else {
                        let most = settings.maximum_response_body;
                        return images::read(&source.href, answer, most, &images.own).await;
                    };
                    if left == 0 {
                        return Err(images::own_loop(&source.href));
                    }
                    left -= 1;
                    let checked = rules.source(&to, true);
                    source = checked.map_err(|why| Failure::told(StatusCode::BAD_REQUEST, &why))?;
                }
            })
        })
    }

    /// Makes a page of the Pages Router again. For one of the App Router gives the tags that make it old
    /// (`revalidatePath` in `server/web/spec-extension/revalidate.ts`).
    pub async fn purge(self: &Arc<Self>, path: &str) -> Result<Vec<String>, String> {
        let base = &self.manifest.base_path;
        let own = path.strip_prefix(base.as_str());
        let own = own.filter(|own| own.is_empty() || own.starts_with('/'));
        let own = own.unwrap_or(path).trim_end_matches('/');
        let path = if own.is_empty() { "/" } else { own };
        if !path.starts_with('/') {
            return Err("a path starts with a slash".to_owned());
        }
        let nothing = || "the app has no such page".to_owned();
        let kind_of = |output: &Output| match output {
            Output::Function { kind, .. } | Output::Prerender { kind, .. } => Some(*kind),
            _ => None,
        };
        // The name of a route stands for all of its pages. `[` can be a part of a path too.
        let route = self.manifest.outputs.get(&format!("{base}{path}"));
        if let Some(kind) = route.filter(|_| path.contains('[')).and_then(kind_of) {
            return match kind {
                Kind::AppPage | Kind::AppRoute => {
                    let file = route.and_then(|output| self.app_file(output));
                    let end = if kind == Kind::AppPage {
                        "page"
                    } else {
                        "route"
                    };
                    Ok(vec![format!(
                        "_N_T_{}",
                        file.unwrap_or_else(|| format!("{path}/{end}"))
                    )])
                }
                _ => Err(
                    "a route of the Pages Router has no name for all of its pages. Name each page"
                        .to_owned(),
                ),
            };
        }
        let request = self.ask_self(&Method::GET, &format!("{base}{path}"));
        let mut request = request.map_err(|_| nothing())?;
        let url = url_of(&request).ok_or_else(nothing)?;
        let target = self.router.page(&url, request.headers()).target;
        let output = target.and_then(|t| self.manifest.output(&t.pathname).map(|(_, o)| o));
        match output.and_then(kind_of).ok_or_else(nothing)? {
            Kind::AppPage | Kind::AppRoute => {
                let mut tags = vec![format!("_N_T_{path}")];
                if path == "/" {
                    tags.push("_N_T_/index".to_owned());
                }
                return Ok(tags);
            }
            Kind::PagesApi => return Err("an API route has no pages".to_owned()),
            Kind::Pages => {}
        }
        let id = self.manifest.preview_id.as_deref();
        let id = id.and_then(|id| HeaderValue::from_str(id).ok());
        let id = id.ok_or("the build has no ID for this. Build the app again")?;
        request.headers_mut().insert(REVALIDATE, id);
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let answer = self.answer(request, peer, Asker::Optimizer).await;
        let answer = answer.map_err(|e| e.to_string())?;
        // As `res.revalidate()`: a page that is gone is a success too.
        let (status, cache) = (answer.status(), text(answer.headers(), "x-nextjs-cache"));
        let is_new = cache == Some("REVALIDATED") || status.is_success();
        // The new version is whole when its answer is.
        let end = answer.into_body().collect().await;
        if !is_new || end.is_err() {
            return Err(format!(
                "the app answered {status}, so the old page stays. Its log says why"
            ));
        }
        Ok(vec![])
    }

    /// The file of a route within the app folder, as the tags of Next.js have it: with the groups that no address
    /// shows, such as `/(shop)/products/[id]/page` (`getDerivedTags` in `server/lib/implicit-tags.ts`).
    fn app_file(&self, output: &Output) -> Option<String> {
        let (Output::Function { run, .. } | Output::Prerender { run: Some(run), .. }) = output
        else {
            return None;
        };
        let app = self.manifest.dist_dir.join("server/app");
        let file = self.settings.build.join("files").join(run);
        let (app, file) = (app.canonicalize().ok()?, file.canonicalize().ok()?);
        let file = file.strip_prefix(app).ok()?.with_extension("");
        Some(format!("/{}", file.to_str()?))
    }

    /// Lets the cache handlers of the app hear of a tag, as `revalidateTag` does. Other servers may share what they
    /// keep. Does nothing for an app without one.
    pub async fn purge_in_app(&self, tag: &str) -> Result<(), String> {
        if !self.manifest.own_cache {
            return Ok(());
        }
        let run = self
            .manifest
            .outputs
            .values()
            .find_map(|output| match output {
                Output::Function { kind, run }
                | Output::Prerender {
                    kind,
                    run: Some(run),
                    ..
                } if *kind != Kind::PagesApi => Some(run),
                _ => None,
            });
        let run = run.ok_or("the app has no page")?;
        let message = serde_json::json!({
            "purge": [tag],
            "run": run,
            "authority": self.settings.authority,
        });
        let request = self.ask_self(&Method::POST, "/");
        let mut request = request.map_err(|_| "the server has no address".to_owned())?;
        let told = async {
            request.headers_mut().insert(INVOKE, for_worker(&message)?);
            let target = PathAndQuery::from_static("/");
            let answer = self.proxy.send(request, target).await?;
            let status = answer.status();
            let why = answer.into_body().collect().await?.to_bytes();
            Ok::<_, Error>((status, String::from_utf8_lossy(&why).into_owned()))
        };
        match told.await {
            Ok((StatusCode::OK, _)) => Ok(()),
            Ok((_, why)) => Err(format!("the cache handler of the app failed: {why}")),
            Err(e) => Err(format!("the cache handler of the app cannot be told: {e}")),
        }
    }

    /// What the cache has for a visit of an address (OBS-2).
    pub async fn explain(self: &Arc<Self>, address: &Address) -> Result<Explained, String> {
        let request = self.ask_self(&Method::GET, &address.path);
        let mut request = request.map_err(|_| "the app cannot have this address".to_owned())?;
        let host = HeaderValue::from_str(&address.host).map_err(|e| e.to_string())?;
        request.headers_mut().insert(header::HOST, host);
        request.extensions_mut().insert(Question {
            is_https: address.is_https,
        });
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let answer = self.answer(request, peer, Asker::Client).await;
        let mut answer = answer.map_err(|e| e.to_string())?;
        let explained = answer.extensions_mut().remove();
        Ok(explained.unwrap_or_else(|| Explained::of_answer(&answer)))
    }

    /// What to say when something else than a page answers. A visit would send some of them to other servers.
    fn explain_others(
        &self,
        request: &Request<RequestBody>,
        resolution: &Resolution,
    ) -> Option<Explained> {
        if !is_question(request.extensions()) {
            return None;
        }
        if let Some(url) = &resolution.external_rewrite {
            let why = format!("A rule or the middleware sends it to {url}");
            return Some(Explained::none(why));
        }
        let target = resolution.target.as_ref();
        let output = target.and_then(|target| self.manifest.output(&target.pathname));
        let output = output.filter(|(name, _)| !self.error_pages.contains(*name));
        let Some((_, output)) = output else {
            let is_redirect = resolution.headers.contains_key(header::LOCATION);
            let why = "The app has no page for this address, so the visitor gets the one for 404";
            return (!is_redirect).then(|| Explained::none(why));
        };
        let why = match output {
            Output::Static { .. } => "A file of the build, which never gets old",
            Output::Image => {
                "An image. `x-nextjs-cache` of its answer says what the cache of images has"
            }
            Output::Function { kind, .. } | Output::Prerender { kind, .. }
                if *kind == Kind::PagesApi =>
            {
                "An API route, which runs for each visit"
            }
            _ => return None,
        };
        Some(Explained::none(why))
    }

    async fn explain_build(&self, page: &Prerender, route: &str) -> Explained {
        let made = tokio::fs::metadata(&page.file).await;
        let made = made.and_then(|meta| meta.modified()).ok();
        let tags = page.headers.get(TAGS).into_iter().flatten();
        let tags = tags.flat_map(|tags| tags.split(',')).map(str::to_owned);
        Explained::of_build(page, self.page_name(route), tags.collect(), made)
    }

    async fn explain_worker(
        &self,
        request: Request<RequestBody>,
        invoke: Invoke<'_>,
        route: &str,
    ) -> Result<Response<Body>, Error> {
        let answer = self.invoke(request, invoke).await?;
        if text(answer.headers(), INVOKE.as_str()) != Some("explained") {
            return Ok(answer);
        }
        let entry = answer.into_body().collect().await?.to_bytes();
        let entry: Entry = serde_json::from_slice(&entry)?;
        Ok(Explained::of_worker(entry, self.page_name(route)).into_answer())
    }

    /// A request for an image of the app, with no header of the client: the result is for everybody. As in
    /// `next start`, the app still learns the address of the one who asked first.
    fn ask_self(&self, method: &Method, href: &str) -> Result<Request<RequestBody>, Failure> {
        let url = Url::parse("http://n")?.join(href)?;
        let mut request = Request::builder()
            .method(method)
            .uri(&url[url::Position::BeforePath..url::Position::AfterQuery]);
        request = request.header(header::HOST, &self.settings.authority);
        Ok(request.body(RequestBody::default())?)
    }

    async fn output(
        &self,
        mut request: Request<RequestBody>,
        url: &Url,
        resolution: &Resolution,
        target: &Target,
        (name, output): (&str, &Output),
    ) -> Result<Response<Body>, Error> {
        let readable = matches!(*request.method(), Method::GET | Method::HEAD);
        let (kind, run, page, route) = match output {
            Output::Static { .. } => return self.static_file(request, resolution, output).await,
            Output::Function { kind, run } => (*kind, Some(run), None, None),
            // `answer` has it already.
            Output::Image => return self.not_found(request, &resolution.headers).await,
            Output::Prerender {
                kind,
                run,
                page,
                route,
                ..
            } => (*kind, run.as_ref(), page.as_ref(), route.as_deref()),
        };

        let status = resolution.status.map(StatusCode::from_u16).transpose()?;
        let route = route.unwrap_or(name);
        let error = self.error_status(route, kind, run);
        let status = status.or(error);
        // Before `vary`, which can remove a header that the hash covers.
        if let Some(location) = self.wrong_param(kind, url, request.headers()) {
            return temporary(&location, &resolution.headers);
        }
        rsc::mark(kind, &mut request);
        let is_rsc = rsc::is_rsc(request.headers());
        let mut headers = resolution.headers.clone();
        let vary = self.vary(target, kind, is_rsc, request.headers_mut());
        headers.extend(vary.clone().map(|vary| (header::VARY, vary)));
        let may_be_action = rsc::may_be_action(request.method(), request.headers());
        let bypass = self.bypass.get(name);
        let must_run = may_be_action || bypass.is_some_and(|b| b.matches(url, request.headers()));
        let is_data = request.uri().path().contains("/_next/data/");
        let is_named = is_data && self.names_data(&request);
        if let Some(mut response) = refuse(&request, output, (kind, error), &headers) {
            if is_named || request.headers().contains_key(DATA) {
                self.name_route(route, response.headers_mut());
            }
            return Ok(response);
        }
        if request.headers().contains_key(PREFETCH)
            && !is_ssg(output, kind, route)
            && error.is_none()
        {
            return no_prefetch(self.without_locale(self.page_name(route)), &headers);
        }
        // A page has data for RSC requests; the prerender of a route handler does not.
        let variant = if is_rsc && kind == Kind::AppPage && page.is_some() {
            rsc::output(name, &self.manifest.base_path, request.headers())
                .and_then(|data| self.prerender(&data))
        } else {
            page
        };
        let params = self.params(route, &target.url_pathname);
        // A path that is not UTF-8 is an error of the client, also for a page that is only a file.
        let is_text = !matches!(params, Some(Err(_)));
        let run = run.or(self.manifest.error.run.as_ref().filter(|_| !is_text));
        let answers = match variant {
            Some(page) if is_text && run.is_some() => {
                readable && !must_run && self.answers(name, page, request.headers()).await
            }
            // Without a function, the page of the build is the only answer.
            _ => is_text,
        };
        if let Some(page) = variant.filter(|_| answers && is_question(request.extensions())) {
            return Ok(self.explain_build(page, route).await.into_answer());
        }
        if let Some(page) = variant.filter(|_| answers) {
            let page = Page {
                prerender: page,
                status,
                cached: run.is_some(),
                config_headers: &resolution.headers,
                vary,
                kind,
            };
            if let Some(mut response) = self.page(page, &request).await? {
                // Only `answer` sets it. A worker names the page itself. The pages for errors get their
                // status after their name (`renderToResponseWithComponentsImpl`).
                let is_ok = response.status() == StatusCode::OK
                    || matches!(self.without_locale(self.page_of(route)), "/404" | "/500");
                if request.headers().contains_key(DATA) && is_ok {
                    self.name_route(route, response.headers_mut());
                }
                if is_data && !(is_named && (is_ok || is_known(status, response.status()))) {
                    response.headers_mut().remove("x-nextjs-matched-path");
                }
                return Ok(response);
            }
        }
        let Some(run) = run else {
            return Ok(method_not_allowed());
        };
        let query = rewritten_query(url, target);
        let lists = target.lists.iter();
        let lists = lists.filter(|name| query.iter().flatten().any(|(k, _)| k == *name));
        let invoke = Invoke {
            run,
            status,
            headers,
            lists: lists.cloned().collect(),
            query,
            params,
            names_route: is_named && route.contains('['),
            is_refused: false,
        };
        self.run(request, invoke, name, route).await
    }

    /// Lets the worker answer with the output `name` of `route`.
    async fn run(
        &self,
        request: Request<RequestBody>,
        invoke: Invoke<'_>,
        name: &str,
        route: &str,
    ) -> Result<Response<Body>, Error> {
        let names_route = invoke.names_route;
        if is_question(request.extensions()) {
            return self.explain_worker(request, invoke, route).await;
        }
        let mut response = if self.is_revalidation(request.headers()) {
            self.replace(Some(name), request, invoke).await?
        } else {
            self.invoke(request, invoke).await?
        };
        if names_route && response.status() == StatusCode::NOT_FOUND {
            self.name_route(route, response.headers_mut());
        }
        Ok(response)
    }

    /// The status of a page for errors under its own address (`base-server.ts`). The data of the page
    /// for 500 is the page itself, and that of the page for 404 is data as any other. Without a pages
    /// folder, the page for "not found" is at both addresses. `name` is that of the route: `/404` can also
    /// be a path of `/[id]`, which is a page as any other.
    fn error_status(&self, name: &str, kind: Kind, run: Option<&PathBuf>) -> Option<StatusCode> {
        let is_data = name.contains("/_next/data/");
        let is_not_found = || match &self.manifest.not_found {
            Output::Function { run: own, .. } => Some(own) == run,
            Output::Prerender { run: own, .. } => own.as_ref() == run,
            Output::Static { .. } | Output::Image => false,
        };
        match self.without_locale(self.page_of(name)) {
            _ if !matches!(kind, Kind::Pages | Kind::AppPage) => None,
            "/404" if !is_data => Some(StatusCode::NOT_FOUND),
            "/500" if kind == Kind::AppPage && is_not_found() => Some(StatusCode::NOT_FOUND),
            "/500" => Some(StatusCode::INTERNAL_SERVER_ERROR),
            _ => None,
        }
    }

    /// Whether the answer to a request for data names its page.
    fn names_data(&self, request: &Request<RequestBody>) -> bool {
        // No address of the client router, and `next start` does not name the page then.
        let has_slash = request.uri().path().ends_with('/');
        // With middleware, `answer` sets the header, and middleware can take it away.
        let is_plain = !self.router.has_middleware() || request.headers().contains_key(DATA);
        !has_slash && is_plain
    }

    /// The name of this server, without its port.
    fn own_name(&self) -> &str {
        let own = &self.settings.authority;
        own.rsplit_once(':').map_or(&**own, |(name, _)| name)
    }

    /// What answers for a path that nothing has, when it is not the page for "not found".
    fn unknown(
        &self,
        resolution: &Resolution,
        url: &Url,
        request: &HeaderMap,
    ) -> Option<Result<Response<Body>, Error>> {
        let route = resolution.no_fallback.as_deref();
        // The page looks at the parameter before it looks for the path.
        if route.is_some()
            && let Some(location) = self.wrong_param(Kind::Pages, url, request)
        {
            return Some(temporary(&location, &resolution.headers));
        }
        let path = resolution.missing.as_deref()?;
        let has_page = self.manifest.base_path.is_empty() && self.has_app_not_found();
        if has_page || !request.contains_key(DATA) {
            return None;
        }
        let mut headers = resolution.headers.clone();
        // A page of the app folder says what its answer depends on, also when it does not have the path.
        if let Some((_, output)) = self.manifest.output(route.unwrap_or_default())
            && let Output::Function { kind, .. } | Output::Prerender { kind, .. } = output
            && kind.is_app()
        {
            headers.append(header::VARY, HeaderValue::from_static(VARY_RSC));
        }
        Some(no_data(path, &headers))
    }

    /// `_error` checks the `_rsc` of the request as any page does, before it shows the error.
    pub fn wrong_param_of_error(
        &self,
        url: &Url,
        request: &HeaderMap,
    ) -> Option<Result<Response<Body>, Error>> {
        self.manifest.error.run.as_ref()?;
        let location = self.wrong_param(Kind::Pages, url, request)?;
        let no_store = HeaderValue::from_static(NO_STORE);
        let headers = HeaderMap::from_iter([(header::CACHE_CONTROL, no_store)]);
        Some(temporary(&location, &headers))
    }

    /// Where a request for RSC data with a wrong `_rsc` goes. Only the header counts here, not a path that ends in
    /// `.rsc`. `handleApiRequest` comes before the check.
    fn wrong_param(&self, kind: Kind, url: &Url, headers: &HeaderMap) -> Option<String> {
        let is_checked = self.manifest.validate_rsc && kind != Kind::PagesApi;
        (is_checked && rsc::is_rsc(headers))
            .then(|| rsc::wrong_param(url, headers))
            .flatten()
    }

    /// The page that all languages share. Only the build gives such names.
    fn without_locale<'a>(&self, page: &'a str) -> &'a str {
        let i18n = self.manifest.i18n.as_ref();
        let locales = i18n.map_or(&[][..], |i18n| &i18n.locales);
        let mut own = locales.iter().filter_map(|locale| {
            let rest = page.strip_prefix('/')?.strip_prefix(locale.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then_some(rest)
        });
        match own.next() {
            Some("") => "/",
            rest => rest.unwrap_or(page),
        }
    }

    /// The page for "not found" does not know which route it answers for.
    fn name_route(&self, route: &str, headers: &mut HeaderMap) {
        if let Ok(page) = HeaderValue::from_str(self.page_name(route)) {
            headers.entry("x-nextjs-matched-path").or_insert(page);
        }
    }

    async fn static_file(
        &self,
        request: Request<RequestBody>,
        resolution: &Resolution,
        output: &Output,
    ) -> Result<Response<Body>, Error> {
        let Output::Static {
            file,
            content_type,
            immutable,
            headers: extra,
        } = output
        else {
            return self.not_found(request, &resolution.headers).await;
        };
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return self.no_method(request, &resolution.headers).await;
        }
        let output = (&**file, &**content_type, *immutable, extra);
        let mut response = self.file(&request, &resolution.headers, output).await?;
        if let Some(status) = resolution.status
            && response.status() == StatusCode::OK
        {
            // Of middleware. `send` leaves it.
            *response.status_mut() = StatusCode::from_u16(status)?;
        }
        Ok(response)
    }

    /// A file has no other methods. The page for errors says so (`router-server.ts`).
    async fn no_method(
        &self,
        request: Request<RequestBody>,
        config_headers: &HeaderMap,
    ) -> Result<Response<Body>, Error> {
        let mut headers = config_headers.clone();
        headers.insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        if request.method() == Method::OPTIONS {
            return Ok(no_options(&headers));
        }
        let Some(run) = &self.manifest.error.run else {
            let mut response = method_not_allowed();
            extend(response.headers_mut(), &headers);
            return Ok(response);
        };
        let invoke = Invoke {
            run,
            status: Some(StatusCode::METHOD_NOT_ALLOWED),
            headers,
            query: None,
            lists: vec![],
            params: None,
            names_route: false,
            is_refused: false,
        };
        self.invoke(request, invoke).await
    }

    /// Sends a static file: its path, its type, whether its name has a hash, and its own headers.
    async fn file(
        &self,
        request: &Request<RequestBody>,
        config_headers: &HeaderMap,
        (file, content_type, immutable, extra): (&Path, &str, bool, &BTreeMap<String, Vec<String>>),
    ) -> Result<Response<Body>, Error> {
        let (method, headers) = (request.method(), request.headers());
        let etags = self.manifest.etags;
        let mut response =
            files::send(method, headers, file, content_type, immutable, etags).await?;
        let own = response.headers_mut();
        if !config_headers.contains_key(header::CACHE_CONTROL) {
            copy_headers(extra, own)?;
        }
        for (name, value) in config_headers {
            if name == header::SET_COOKIE {
                own.append(name, value.clone());
            } else {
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

    /// The same, as the app knows its home page.
    fn page_name<'a>(&self, pathname: &'a str) -> &'a str {
        match self.page_of(pathname) {
            "" | "/index" => "/",
            page => page,
        }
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

    /// Whether this is `res.revalidate()` of the app: only the server and the app know the ID.
    fn is_revalidation(&self, headers: &HeaderMap) -> bool {
        let id = self.manifest.preview_id.as_deref();
        id.is_some() && text(headers, REVALIDATE) == id
    }

    /// `setVaryHeader` (`base-server.ts`): what to add to `vary`. The handlers leave it to the server.
    fn vary(
        &self,
        target: &Target,
        kind: Kind,
        is_rsc: bool,
        request: &mut HeaderMap,
    ) -> Option<HeaderValue> {
        if kind.is_app() && self.router.could_be_intercepted(&target.url_pathname) {
            return HeaderValue::from_str(&format!("{VARY_RSC}, {NEXT_URL}")).ok();
        }
        // `handleApiRequest` comes before it.
        if kind == Kind::PagesApi {
            return None;
        }
        request.remove(NEXT_URL);
        (kind.is_app() || is_rsc).then_some(HeaderValue::from_static(VARY_RSC))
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

    /// Whether the build's version of the page `name` still answers. When its time is over, it never does again.
    async fn answers(&self, name: &str, page: &Prerender, headers: &HeaderMap) -> bool {
        if !self.is_current(page, headers) {
            return false;
        }
        let answers = self.is_from_build(page).await;
        if !answers && page.revalidate.is_some() {
            self.expire(name, page);
        }
        answers
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Version>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets the worker make a page again because an API route asked for it. The page has no cache tag
    /// that could say so, and its HTML and its data change together.
    ///
    /// The worker writes over the files of the build. A reader could get a part of one, so copies answer
    /// until it is done. The worker does not answer meanwhile: it could read an old file just before
    /// the new version is there, and then keep the old one.
    ///
    /// A page that is gone now, that throws or that never was (no `name`) shows a page for errors, and
    /// the worker makes that one again too.
    async fn replace(
        &self,
        name: Option<&str>,
        request: Request<RequestBody>,
        invoke: Invoke<'_>,
    ) -> Result<Response<Body>, Error> {
        let mut held = Held {
            service: self,
            files: vec![],
            status: None,
        };
        let own = name.map_or_default(|name| self.pages_of(name));
        let base = &self.manifest.base_path;
        let locale = locale_of(&request);
        let own_language = locale.map_or_default(|name| format!("/{name}"));
        let errors = ["/404", "/500"].map(|page| format!("{base}{own_language}{page}"));
        let errors = errors.map(|page| self.pages_of(&page));
        let not_found = match self.manifest.not_found_in(locale) {
            Output::Prerender { page, .. } => page.as_ref(),
            _ => None,
        };
        let errors = errors.into_iter().flatten().chain(not_found);
        let all = own.into_iter().map(|page| (page, true));
        for (page, is_own) in all.chain(errors.map(|page| (page, false))) {
            if held.files.iter().any(|(file, _)| file == page.own_file()) {
                continue;
            }
            // The worker writes only what a function makes. It could not answer for the others.
            if page.hash.is_none() || !self.is_from_build(page).await {
                continue;
            }
            let content = tokio::fs::read(&page.file).await?;
            let mut files = self.lock();
            match files.get_mut(page.own_file()) {
                Some(Version::Held(_, count)) => *count += 1,
                Some(Version::Newer) => continue,
                Some(Version::Build(_)) | None => {
                    files.insert(page.own_file().to_owned(), Version::Held(content.into(), 1));
                }
            }
            held.files.push((page.own_file().to_owned(), is_own));
        }
        let response = self.invoke(request, invoke).await?;
        held.status = Some(response.status());
        Ok(response)
    }

    /// The prerenders that change together with the output `name`: HTML and data.
    fn pages_of(&self, name: &str) -> Vec<&Prerender> {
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
        html.chain(rsc)
            .filter_map(|output| match output {
                Output::Prerender { page, .. } => page.as_ref(),
                _ => None,
            })
            .collect()
    }

    /// Whether the build's version of a page still answers. An earlier run of the server may have
    /// revalidated the page: the worker then wrote the new version to the same file, and its status
    /// and headers to another, which the worker reads. While this server runs, `is_current` and
    /// `replace` say it, so one look is enough.
    async fn is_from_build(&self, page: &Prerender) -> bool {
        let Some(hash) = &page.hash else {
            return true;
        };
        if let Some(version) = self.lock().get(page.own_file()) {
            return version.answers();
        }
        let hash_of = async |file: &Path| {
            let content = tokio::fs::read(file).await;
            content.map(|content| etag::generate(&content))
        };
        // A redirect has no body, so all of the news can be in its headers.
        let is_replaced = match &page.newer {
            Some(newer) => tokio::fs::try_exists(newer).await.unwrap_or(true),
            None => false,
        };
        let same = !is_replaced
            && hash_of(&page.file).await.is_ok_and(|now| now == *hash)
            && hash_of(&page.file.with_extension("meta")).await.ok() == page.meta_hash;
        let made = tokio::fs::metadata(&page.file).await;
        let made = made.and_then(|meta| meta.modified());
        let version = match (same, page.revalidate) {
            (true, None) => Version::Build(None),
            // As `FileSystemCache.get`: a file of the build has no other time. After `calculateRevalidate`.
            (true, Some(seconds)) => made.map_or(Version::Newer, |made| {
                Version::Build(made.checked_add(Duration::from_secs(seconds)))
            }),
            (false, _) => Version::Newer,
        };
        // `replace` may have been here meanwhile, and it knows better.
        let mut files = self.lock();
        let version = files.entry(page.own_file().to_owned()).or_insert(version);
        version.answers()
    }

    /// The time of a page is over: the worker answers, and may write to its files. So from now on none of them
    /// is the build's, also when it looks new again.
    fn expire(&self, name: &str, page: &Prerender) {
        self.give_up(self.pages_of(name).into_iter().chain([page]));
    }

    /// Another server made a newer version of a page. The worker knows where to get it.
    pub fn replaced(&self, name: &str) {
        let not_found = match &self.manifest.not_found {
            Output::Prerender { page, .. } if self.error_pages.contains(name) => page.as_ref(),
            _ => None,
        };
        self.give_up(self.pages_of(name).into_iter().chain(not_found));
    }

    fn give_up<'a>(&self, pages: impl Iterator<Item = &'a Prerender>) {
        let mut files = self.lock();
        for page in pages {
            // `replace` says itself what comes after it.
            if !matches!(files.get(page.own_file()), Some(Version::Held(..))) {
                files.insert(page.own_file().to_owned(), Version::Newer);
            }
        }
    }

    /// The build's version of a page, whole. `None` when a newer one came meanwhile.
    async fn content(&self, page: &Prerender) -> io::Result<Option<Bytes>> {
        let content = tokio::fs::read(&page.file).await;
        // `replace` comes before the worker writes. So without it, what we read is whole.
        match self.lock().get(page.own_file()) {
            Some(Version::Held(copy, _)) => Ok(Some(copy.clone())),
            Some(Version::Newer) => Ok(None),
            Some(Version::Build(_)) | None => content.map(|content| Some(content.into())),
        }
    }

    /// Sends a prerender as `sendRenderResult` does (`server/send-payload.ts`). `None` when a
    /// newer version came meanwhile.
    async fn page(
        &self,
        Page {
            prerender: page,
            status,
            cached,
            config_headers,
            vary,
            kind,
        }: Page<'_>,
        request: &Request<RequestBody>,
    ) -> Result<Option<Response<Body>>, Error> {
        let mut response = Response::new(body::empty());
        *response.status_mut() = match status {
            // `sendResponse` sets that of the route.
            Some(status) if kind != Kind::AppRoute => status,
            _ => StatusCode::from_u16(page.status)?,
        };
        let headers = response.headers_mut();
        headers.extend(config_headers.clone());
        copy_headers(&page.headers, headers)?;
        if let Some(vary) = vary {
            if kind == Kind::AppPage {
                // `app-page-runtime` replaces what is there, also from next.config.
                headers.insert(header::VARY, vary);
            } else if match page.headers.get("vary") {
                // The build can have noted what the server adds.
                Some(own) => kind == Kind::AppRoute && !own.iter().any(|own| vary == own),
                None => true,
            } {
                headers.append(header::VARY, vary);
            }
        }
        if let Some(value) = config_headers.get(header::CACHE_CONTROL)
            && (kind == Kind::Pages || page.revalidate.is_some())
        {
            // `pages-handler` keeps what is set already, and `sendRenderResult` with the time of a page.
            headers.insert(header::CACHE_CONTROL, value.clone());
        }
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
                return Ok(Some(response));
            }
        }
        let Some(content) = self.content(page).await? else {
            return Ok(None);
        };
        // The worker says which tag it revalidated before it writes. So without one, this is whole.
        if cached && !self.is_current(page, request.headers()) {
            return Ok(None);
        }
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(content.len()));
        if request.method() != Method::HEAD {
            *response.body_mut() = body::full(content);
        }
        Ok(Some(response))
    }

    /// `router-server.ts`, at the end of `handleRequest`.
    async fn not_found(
        &self,
        mut request: Request<RequestBody>,
        config_headers: &HeaderMap,
    ) -> Result<Response<Body>, Error> {
        let not_found = self.manifest.not_found_in(locale_of(&request));
        if let Output::Function { kind, .. } | Output::Prerender { kind, .. } = not_found {
            rsc::mark(*kind, &mut request);
        }
        let path = request.uri().path();
        let base = &self.manifest.base_path;
        // Also in a language (`realRequestPathname`).
        let own = self.without_locale(path.strip_prefix(&**base).unwrap_or(path));
        let within = |prefix: &str| path.strip_prefix(prefix).filter(|p| p.starts_with('/'));
        // With languages, a URL as `assetPrefix` does not count here (`I18n::asset_prefix`).
        let i18n = self.manifest.i18n.as_ref();
        let assets = i18n.map_or(&self.manifest.asset_prefix, |i18n| &i18n.asset_prefix);
        let is_asset = [&self.manifest.base_path, assets]
            .into_iter()
            .filter_map(|prefix| within(prefix))
            .chain([path, own])
            .any(|path| path.starts_with("/_next/static/"));
        let mut config_headers = config_headers.clone();
        config_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        if is_asset || is_part(&request) {
            return Ok(no_part(&config_headers));
        }
        let (run, page, kind) = match not_found {
            Output::Function { run, kind } => (Some(run), None, *kind),
            Output::Prerender {
                run, page, kind, ..
            } => (run.as_ref(), page.as_ref(), *kind),
            Output::Static { .. } | Output::Image => (None, None, Kind::Pages),
        };
        let page = self.data_of_not_found(&request).or(page);
        let headers = request.headers();
        // The client router wants the RSC data of the page, which only the function makes.
        let is_rsc = rsc::is_rsc(headers);
        let vary = (kind.is_app() || is_rsc).then_some(HeaderValue::from_static(VARY_RSC));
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
                vary: vary.clone(),
                kind,
            };
            if let Some(response) = self.page(page, &request).await? {
                return Ok(response);
            }
        }
        let Some(run) = run else {
            return Ok(plain(
                StatusCode::NOT_FOUND,
                "This page could not be found.",
            ));
        };
        if let Some(vary) = vary {
            config_headers.append(header::VARY, vary);
        }
        let invoke = Invoke {
            run,
            status: Some(StatusCode::NOT_FOUND),
            headers: config_headers,
            query: None,
            lists: vec![],
            params: None,
            names_route: false,
            is_refused: false,
        };
        if self.is_revalidation(request.headers()) {
            return self.replace(None, request, invoke).await;
        }
        self.invoke(request, invoke).await
    }

    /// For the address of data, `next start` sends the data of the page for "not found".
    fn data_of_not_found(&self, request: &Request<RequestBody>) -> Option<&Prerender> {
        let base = &self.manifest.base_path;
        let path = request.uri().path().strip_prefix(&**base)?;
        path.strip_prefix("/_next/data/")?;
        let locale = locale_of(request);
        let own = match self.manifest.not_found_in(locale) {
            Output::Prerender { kind, .. } => *kind,
            _ => return None,
        };
        let locale = locale.map_or_default(|name| format!("/{name}"));
        let build = &self.manifest.build_id;
        let name = format!("{base}/_next/data/{build}{locale}/404.json");
        match self.manifest.outputs.get(&name) {
            Some(Output::Prerender { page, .. }) if own == Kind::Pages => page.as_ref(),
            _ => None,
        }
    }

    async fn invoke(
        &self,
        mut request: Request<RequestBody>,
        invoke: Invoke<'_>,
    ) -> Result<Response<Body>, Error> {
        if invoke.names_route {
            // Makes the handler name its route, for the client router. The client's own copy of
            // the header is gone.
            request
                .headers_mut()
                .insert(DATA, HeaderValue::from_static("1"));
        }
        let headers: Vec<(&str, String)> = invoke
            .headers
            .iter()
            // In JavaScript, a character of a header stands for one byte.
            .map(|(k, v)| {
                (
                    k.as_str(),
                    v.as_bytes().iter().copied().map(char::from).collect(),
                )
            })
            .collect();
        let locale = request.extensions().get::<Locale>();
        let message = serde_json::json!({
            "locale": locale.map(|l| &l.name),
            "defaultLocale": locale.map(|l| &l.default),
            // Middleware can take it away, and HTTP/1.1 needs one on the way to the worker.
            "hasHost": request.headers().contains_key(header::HOST),
            "keepCookies": request.extensions().get::<KeepsCookies>().is_some(),
            "run": invoke.run,
            "status": invoke.status.map(|s| s.as_u16()),
            "headers": headers,
            "query": invoke.query,
            "lists": invoke.lists,
            // `false`: they cannot be decoded.
            "params": invoke.params.map(|p| p.unwrap_or(false.into())),
            "refused": invoke.is_refused,
            "explain": is_question(request.extensions()),
            "authority": self.settings.authority,
        });
        request.headers_mut().insert(INVOKE, for_worker(&message)?);
        if !request.headers().contains_key(header::HOST) {
            let host = HeaderValue::from_static("localhost");
            request.headers_mut().insert(header::HOST, host);
        }
        // The URL as the client sent it: the handler applies the rewrites itself (`prepare` in
        // `route-module.ts`), and the page shows the address before them.
        let target = original_path(&request);
        let mut response = self.proxy.send(request, target).await?;
        // For us and other hosts, not for the client.
        response.headers_mut().remove(TAGS);
        Ok(response)
    }
}

/// The headers for the answer of another server: those that tell the client router of the rewrite, and the
/// cookies of middleware.
fn for_external(headers: &HeaderMap, kept: Option<&KeepsCookies>) -> HeaderMap {
    let names = [REWRITTEN_PATH, REWRITTEN_QUERY].map(HeaderName::from_static);
    let known = names.into_iter().filter_map(|name| {
        let value = headers.get(&name)?.clone();
        Some((name, value))
    });
    let mut own: HeaderMap = known.collect();
    for cookie in kept.iter().flat_map(|kept| &kept.0) {
        own.append(header::SET_COOKIE, cookie.clone());
    }
    own
}

/// Whether the client has the page already, and middleware set no other `status` for it. The build keeps the name
/// of a page with it, and `next start` sends it only with 200.
fn is_known(status: Option<StatusCode>, sent: StatusCode) -> bool {
    status.is_none_or(|status| status == StatusCode::OK) && sent == StatusCode::NOT_MODIFIED
}

/// The language that `answer` found.
fn locale_of(request: &Request<RequestBody>) -> Option<&str> {
    let locale = request.extensions().get::<Locale>();
    locale.map(|locale| locale.name.as_str())
}

/// Our message to the worker, as the value of a header.
pub fn for_worker(message: &serde_json::Value) -> Result<HeaderValue, Error> {
    let message = utf8_percent_encode(&message.to_string(), ESCAPE).to_string();
    Ok(HeaderValue::from_str(&message)?)
}

/// `encodeHeaderSafe` (`server/lib/encode-header-safe.ts`): how Next.js keeps a cache tag.
pub fn header_safe(tag: &str) -> String {
    percent_encoding::utf8_percent_encode(tag, &OUT_OF_CLASS).to_string()
}

/// Everything outside ASCII comes on top.
const OUT_OF_CLASS: AsciiSet = CONTROLS.remove(b'\t');

/// A path without its percent-encoding: Next.js uses both ways.
pub fn readable(path: &str) -> std::borrow::Cow<'_, str> {
    percent_encoding::percent_decode_str(path).decode_utf8_lossy()
}

/// The names of the pages that the build made, by the path that Next.js has in the key of its cache
/// (`normalizePagePath` in `shared/lib/page-path/normalize-page-path.ts`).
pub fn pages(manifest: &Manifest) -> HashMap<String, String> {
    let base = &manifest.base_path;
    let data = format!("{base}/_next/data/");
    let made = manifest.outputs.iter().filter(|(name, output)| {
        !name.starts_with(&data) && matches!(output, Output::Prerender { page: Some(_), .. })
    });
    let names = made.map(|(name, _)| name.clone());
    let not_found = format!("{base}/_not-found");
    names
        .chain([not_found])
        .map(|name| {
            let path = name.strip_prefix(base).unwrap_or(&name);
            let path = match path {
                "" | "/" => "/index".to_owned(),
                path if path == "/index" || path.starts_with("/index/") => format!("/index{path}"),
                path => path.to_owned(),
            };
            (readable(&path).into_owned(), name)
        })
        .collect()
}

/// The cache tags of the pages that the build made.
pub fn tags(manifest: &Manifest) -> HashSet<String> {
    let outputs = manifest.outputs.values().chain(manifest.data.values());
    outputs
        .chain([&manifest.not_found])
        .filter_map(|output| match output {
            Output::Prerender { page, .. } => page.as_ref()?.headers.get(TAGS),
            _ => None,
        })
        .flatten()
        .flat_map(|tags| tags.split(','))
        .map(str::to_owned)
        .collect()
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
fn url_of(request: &Request<RequestBody>) -> Option<Url> {
    let host = text(request.headers(), "host")?;
    // A host is only a name and a port: nothing that could change the path.
    if host.is_empty() || host.contains(['/', '\\', '?', '#', '@', ' ']) {
        return None;
    }
    Url::parse(&format!("http://{host}{}", original_path(request))).ok()
}

pub fn original_path(request: &Request<RequestBody>) -> PathAndQuery {
    request
        .uri()
        .path_and_query()
        .cloned()
        .unwrap_or(PathAndQuery::from_static("/"))
}

/// `normalizeRepeatedSlashes` (`shared/lib/utils.ts`), which `base-server.ts` applies first.
fn without_repeated_slashes(request: &Request<RequestBody>) -> Option<String> {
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
pub fn redirect(location: &str, status: StatusCode) -> Result<Response<Body>, Error> {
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

pub fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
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
fn header_size(request: &Request<RequestBody>) -> usize {
    let headers = request.headers().iter();
    let headers = headers.map(|(name, value)| name.as_str().len() + value.len());
    original_path(request).as_str().len() + headers.sum::<usize>()
}

/// An answer to a request that we do not read to its end, so the connection cannot serve another.
pub fn closing(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(body::empty());
    *response.status_mut() = status;
    let close = HeaderValue::from_static("close");
    response.headers_mut().insert(header::CONNECTION, close);
    response
}

/// `base-server.ts`: only a route handler can answer OPTIONS.
/// Answers a request that a page does not want.
fn refuse(
    request: &Request<RequestBody>,
    output: &Output,
    (kind, error): (Kind, Option<StatusCode>),
    headers: &HeaderMap,
) -> Option<Response<Body>> {
    let is_rsc = rsc::is_rsc(request.headers());
    if error == Some(StatusCode::NOT_FOUND) && !is_rsc && is_part(request) {
        return Some(no_part(headers));
    }
    let read_only = matches!(output, Output::Prerender { read_only, .. } if *read_only);
    let readable = matches!(*request.method(), Method::GET | Method::HEAD);
    // Pages for errors answer to every method.
    if read_only
        && !readable
        && error.is_none()
        && !rsc::may_be_action(request.method(), request.headers())
    {
        let mut response = method_not_allowed();
        extend(response.headers_mut(), headers);
        return Some(response);
    }
    // The page for 404 answers, and any page for errors that is only a file.
    let has_function = !matches!(output, Output::Prerender { run: None, .. });
    let answers = match error {
        Some(StatusCode::NOT_FOUND) => true,
        Some(_) => !has_function,
        None => kind == Kind::AppRoute || kind == Kind::PagesApi,
    };
    (request.method() == Method::OPTIONS && !answers).then(|| no_options(headers))
}

/// `isNonHtmlSecFetchDest`: whether a browser asks for something that cannot be a page.
const NOT_HTML: [&str; 17] = [
    "audio",
    "audioworklet",
    "font",
    "image",
    "json",
    "manifest",
    "paintworklet",
    "report",
    "script",
    "serviceworker",
    "sharedworker",
    "style",
    "track",
    "video",
    "webidentity",
    "worker",
    "xslt",
];

fn is_part(request: &Request<RequestBody>) -> bool {
    matches!(*request.method(), Method::GET | Method::HEAD)
        && text(request.headers(), "sec-fetch-dest").is_some_and(|dest| NOT_HTML.contains(&dest))
}

fn no_part(config_headers: &HeaderMap) -> Response<Body> {
    let mut response = plain(StatusCode::NOT_FOUND, "Not Found");
    let headers = response.headers_mut();
    extend(headers, config_headers);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    response
}

/// No page has the data (`render404` for `isNextDataReq` in `base-server.ts`).
fn no_data(path: &str, config_headers: &HeaderMap) -> Result<Response<Body>, Error> {
    let mut response = Response::new(body::full("{}"));
    *response.status_mut() = StatusCode::NOT_FOUND;
    let headers = response.headers_mut();
    headers.extend(config_headers.clone());
    headers.insert("x-nextjs-matched-path", HeaderValue::from_str(path)?);
    let json = HeaderValue::from_static("application/json");
    headers.insert(header::CONTENT_TYPE, json);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    Ok(response)
}

/// `isSSG` in `renderToResponseWithComponentsImpl`: a page with `getStaticProps`, or what the build made
/// of the app folder, without parameters. API routes of the Pages Router do not come there.
fn is_ssg(output: &Output, kind: Kind, route: &str) -> bool {
    match output {
        Output::Prerender { run, .. } if kind == Kind::Pages => run.is_some(),
        Output::Prerender { .. } if kind.is_app() => !route.contains('['),
        _ => kind != Kind::Pages && !kind.is_app(),
    }
}

/// The client router asked for data before somebody clicks, and only a run of the page can make it
/// (`renderToResponseWithComponentsImpl` in `base-server.ts`).
fn no_prefetch(page: &str, config_headers: &HeaderMap) -> Result<Response<Body>, Error> {
    let mut response = Response::new(body::full("{}"));
    let headers = response.headers_mut();
    headers.extend(config_headers.clone());
    headers.insert("x-matched-path", HeaderValue::from_str(page)?);
    headers.insert("x-middleware-skip", HeaderValue::from_static("1"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    Ok(response)
}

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
