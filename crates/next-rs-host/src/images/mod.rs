//! `/_next/image`: `handleNextImageRequest` of `next start` (`server/next-server.ts`).

mod address;
mod cache;
mod decode;
mod fetch;
mod optimize;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use http_body_util::BodyExt as _;
use next_rs_image::{Format, Params, Plan, Rules, content_disposition, max_age, plan};
use next_rs_protocol::ImageSettings;
use next_rs_supervisor::log;
use sha2::{Digest as _, Sha256};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;
use url::Url;

use self::cache::{Cache, Entry, Head, now};
pub use self::fetch::fetch;
use self::optimize::Optimizer;
pub use self::optimize::shared_slots;
use crate::body::{self, Body};
use crate::files;

/// Increase it when the images that we make change.
const VERSION: &str = "next-rs 1";
/// How many large sources may be in memory, for each of the two kinds. Each has up to `maximumResponseBody`
/// bytes.
const SOURCES: usize = 16;
/// How many images may be in the making. The work goes on without the client, so somebody who asks for ever new
/// addresses and leaves would fill the memory (SEC-8).
const MOST_RUNNING: usize = 1024;

/// Why there is no image.
#[derive(Debug, Clone)]
pub enum Failure {
    /// The client hears why (`ImageError`).
    Told(StatusCode, String),
    /// Only the log hears why.
    Broken(String),
}

impl Failure {
    pub fn told(status: StatusCode, text: &str) -> Self {
        let is_error = status.as_u16() >= 400;
        let status = if is_error {
            status
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        Self::Told(status, text.to_owned())
    }
}

impl<E: std::error::Error> From<E> for Failure {
    fn from(e: E) -> Self {
        let causes = std::iter::successors(e.source(), |e| e.source());
        let causes = causes.map(|e| format!(": {e}"));
        Self::Broken(format!("{e}{}", causes.collect::<String>()))
    }
}

/// Logs what went wrong. The client chooses the address of an image, so it must not make a line of its own.
fn complain(line: fmt::Arguments<'_>) {
    let line = line.to_string().replace(char::is_control, " ");
    log::error(format_args!("{line}"));
}

/// An address for the log. The query and the password can be a secret that opens the image (SEC-1).
fn shown(url: &Url) -> String {
    let mut url = url.clone();
    // Both fail only where there is none.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let query = url.query().map_or("", |_| "?...");
    url.set_query(None);
    url.set_fragment(None);
    format!("{url}{query}")
}

/// The same for what a client asks for, which can be a path of the app.
fn shown_href(href: &str) -> String {
    if let Ok(url) = Url::parse(href) {
        return shown(&url);
    }
    let end = href.find(['?', '#']).unwrap_or(href.len());
    let query = if end < href.len() { "?..." } else { "" };
    format!("{}{query}", &href[..end])
}

/// `isRedirectStatus`
pub fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// The image as it came (`ImageUpstream`).
pub struct Source {
    body: Bytes,
    cache_control: String,
    etag: Option<String>,
    /// The right to keep it in memory.
    permit: Option<OwnedSemaphorePermit>,
}

impl Source {
    pub fn new(headers: &HeaderMap, body: Bytes, permit: Option<OwnedSemaphorePermit>) -> Self {
        let all = headers.get_all(header::CACHE_CONTROL).iter();
        let all: Vec<_> = all.map(|v| String::from_utf8_lossy(v.as_bytes())).collect();
        // `extractEtag`
        let etag = headers.get(header::ETAG).filter(|etag| !etag.is_empty());
        Self {
            body,
            cache_control: all.join(", "),
            etag: etag.map(|etag| base64(etag.as_bytes(), false)),
            permit,
        }
    }
}

/// Seconds until we try an image again that failed for a reason of the moment.
const AGAIN: i64 = 10;
const OWN_ANSWER: &str = "\"url\" parameter is valid but internal response is invalid";
/// The time that the app gets to send an image, after its headers. The memory for sources is limited, so
/// nobody may hold it for ever.
const OWN_TIMEOUT: Duration = Duration::from_mins(1);
/// The time that the app gets for the headers. Everybody who wants the image waits for the same answer, so
/// one that never comes would block the image until the server stops, as in `next start`.
const OWN_HEADERS: Duration = Duration::from_mins(5);

/// Waits for an answer of the app.
pub async fn answered<E: From<std::io::Error>>(
    answer: impl Future<Output = Result<Response<Body>, E>>,
) -> Result<Response<Body>, E> {
    let late = |_| Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
    timeout(OWN_HEADERS, answer).await.unwrap_or_else(late)
}

/// Where an answer of the app sends us.
pub fn moved(answer: &Response<Body>) -> Option<String> {
    let location = answer.headers().get(header::LOCATION)?;
    if location.is_empty() {
        return None;
    }
    let location = String::from_utf8_lossy(location.as_bytes()).into_owned();
    let base = Url::parse("http://n").ok()?;
    (is_redirect(answer.status()) && base.join(&location).is_ok()).then_some(location)
}

pub fn own_loop(href: &str) -> Failure {
    let href = shown_href(href);
    complain(format_args!("the image {href} has too many redirects"));
    Failure::told(StatusCode::LOOP_DETECTED, OWN_ANSWER)
}

/// The app gave no answer.
pub fn own_error(href: &str, e: &(dyn std::error::Error + 'static)) -> Failure {
    let href = shown_href(href);
    let causes: Vec<String> = body::causes(e).map(ToString::to_string).collect();
    complain(format_args!("the image {href}: {}", causes.join(": ")));
    let text = "\"url\" parameter is valid but upstream response is invalid";
    Failure::told(StatusCode::INTERNAL_SERVER_ERROR, text)
}

/// Why a body is not here.
enum Unread<E> {
    TooLarge,
    Late,
    Broken(E),
}

/// Reads a body of at most `most` bytes. A source that sends little or nothing must not keep others from the
/// memory, so the right to use it is only for what is large. The time to wait for that right does not count.
async fn collect<B: hyper::body::Body<Data = Bytes> + Unpin>(
    mut body: B,
    most: u64,
    memory: &Arc<Semaphore>,
    mut deadline: Instant,
) -> Result<(Bytes, Option<OwnedSemaphorePermit>, Instant), Unread<B::Error>> {
    const SMALL: usize = 64 * 1024;
    let mut all = BytesMut::new();
    let mut permit = None;
    loop {
        let frame = timeout_at(deadline, body.frame()).await;
        let data = match frame.map_err(|_| Unread::Late)? {
            None => return Ok((all.freeze(), permit, deadline)),
            Some(frame) => frame.map_err(Unread::Broken)?.into_data(),
        };
        let data = data.unwrap_or_default();
        if (all.len() + data.len()) as u64 > most {
            return Err(Unread::TooLarge);
        }
        all.extend_from_slice(&data);
        if permit.is_none() && all.len() > SMALL {
            let start = Instant::now();
            // Nobody closes the semaphore.
            permit = Arc::clone(memory).acquire_owned().await.ok();
            deadline += start.elapsed();
        }
    }
}

/// Reads an image that the app sends (`fetchInternalImage`).
pub async fn read(
    href: &str,
    answer: Response<Body>,
    most: u64,
    memory: &Arc<Semaphore>,
) -> Result<Source, Failure> {
    let refused = |status, why: &str| {
        complain(format_args!("the image {} {why}", shown_href(href)));
        Err(Failure::told(status, OWN_ANSWER))
    };
    let status = answer.status();
    if !status.is_success() {
        return refused(status, &format!("has the status {status}"));
    }
    let (parts, body) = answer.into_parts();
    let deadline = Instant::now() + OWN_TIMEOUT;
    let (body, permit, _) = match collect(body, most, memory, deadline).await {
        Ok(collected) => collected,
        Err(Unread::TooLarge) => return refused(StatusCode::PAYLOAD_TOO_LARGE, "is too large"),
        Err(Unread::Late) => {
            let e = std::io::Error::from(std::io::ErrorKind::TimedOut);
            return Err(own_error(href, &e));
        }
        Err(Unread::Broken(e)) => return Err(own_error(href, &*e)),
    };
    if body.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "is empty");
    }
    Ok(Source::new(&parts.headers, body, permit))
}

/// Gets the source of an image.
pub type Load =
    Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = Result<Source, Failure>> + Send>> + Send>;

/// How an image was found, as `x-nextjs-cache` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Miss,
    Hit,
    Stale,
}

type Outcome = Result<(Entry, Found), Failure>;

pub struct Images {
    rules: Rules,
    cache: Option<Arc<Cache>>,
    optimizer: Optimizer,
    /// The right to keep a large source in memory: for those of the app, and for those of other servers. One slow
    /// server must not stop the images of the app.
    pub own: Arc<Semaphore>,
    pub remote: Arc<Semaphore>,
    /// Ends what is still being made.
    stop: CancellationToken,
    /// The images that are being made. Everybody who wants one waits for the same.
    running: Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>,
    /// The animated images that the log has already.
    said: Mutex<HashSet<String>>,
}

impl Images {
    /// `build` is the folder of the build, and `program` the one that makes the images.
    pub fn new(settings: ImageSettings, base_path: &str, build: &Path, program: PathBuf) -> Self {
        let most = settings.maximum_disk_cache_size;
        let is_kept = settings.keep && most != Some(0);
        let folder = build.join("cache/images");
        let is_inside = cache::is_inside(build, &folder);
        if is_kept && !is_inside {
            let folder = folder.display();
            complain(format_args!(
                "{folder} is a link that leaves the build, so no image is kept"
            ));
        }
        Self {
            cache: (is_kept && is_inside).then(|| Arc::new(Cache::new(folder, most))),
            optimizer: Optimizer::new(program, settings.concurrency),
            own: Arc::new(Semaphore::new(SOURCES)),
            remote: Arc::new(Semaphore::new(SOURCES)),
            stop: CancellationToken::new(),
            running: Mutex::default(),
            said: Mutex::default(),
            rules: Rules::new(settings, base_path),
        }
    }

    /// The same, as one of many apps that share these slots.
    pub fn sharing(mut self, slots: Option<Arc<Semaphore>>) -> Self {
        self.optimizer.shared = slots;
        self
    }

    /// Ends the work that nobody waits for any more, when the server stops. It could hold a request to the worker.
    pub fn stop(&self) {
        self.stop.cancel();
    }

    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    /// Answers a request for an image. `load` gets its source, when it is needed.
    pub async fn answer(
        self: &Arc<Self>,
        method: &Method,
        request: &HeaderMap,
        query: &[(String, String)],
        config_headers: &HeaderMap,
        load: impl FnOnce(&Params) -> Load,
    ) -> Response<Body> {
        let mut response = Response::new(body::empty());
        *response.headers_mut() = config_headers.clone();
        let mut say = |status: StatusCode, text: String| {
            *response.status_mut() = status;
            let length = HeaderValue::from(text.len());
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, length);
            if method != Method::HEAD {
                *response.body_mut() = body::full(text);
            }
        };
        // Node makes one line of several.
        let accept = request.get_all(header::ACCEPT).iter();
        let accept: Vec<_> = accept.filter_map(|value| value.to_str().ok()).collect();
        let params = match self.rules.check(query, &accept.join(", ")) {
            Ok(params) => params,
            Err(why) => {
                say(StatusCode::BAD_REQUEST, why);
                return response;
            }
        };
        let load = load(&params);
        match self.get(&params, load).await {
            Ok((entry, found)) => self.show(response, method, request, &params, &entry, found),
            Err(Failure::Told(status, why)) => {
                say(status, why);
                response
            }
            Err(Failure::Broken(why)) => {
                complain(format_args!(
                    "the image {}: {why}",
                    shown_href(&params.source.href)
                ));
                say(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error".into(),
                );
                response
            }
        }
    }

    /// `sendResponse`
    fn show(
        &self,
        mut response: Response<Body>,
        method: &Method,
        request: &HeaderMap,
        params: &Params,
        entry: &Entry,
        found: Found,
    ) -> Response<Body> {
        let settings = self.rules.settings();
        let headers = response.headers_mut();
        let mut set = |name, value: &[u8]| {
            // What HTTP cannot carry is left out.
            if let Ok(value) = HeaderValue::from_bytes(value) {
                headers.insert(name, value);
            }
        };
        set(header::VARY, b"Accept");
        let cache_control = if params.is_static {
            "public, max-age=315360000, immutable".to_owned()
        } else {
            format!("public, max-age={}, must-revalidate", entry.head.max_age)
        };
        set(header::CACHE_CONTROL, cache_control.as_bytes());
        set(header::ETAG, entry.head.etag.as_bytes());
        if files::not_modified(request, Some(&entry.head.etag), None) {
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            return response;
        }
        set(header::CONTENT_TYPE, entry.format.mime().as_bytes());
        let kind = &settings.content_disposition;
        let name = content_disposition(kind, &params.source.href, entry.format);
        set(header::CONTENT_DISPOSITION, &name);
        let policy = settings.content_security_policy.as_bytes();
        set(header::CONTENT_SECURITY_POLICY, policy);
        let cache: &[u8] = match found {
            Found::Miss => b"MISS",
            Found::Hit => b"HIT",
            Found::Stale => b"STALE",
        };
        set(header::HeaderName::from_static("x-nextjs-cache"), cache);
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(entry.body.len()));
        if method != Method::HEAD {
            *response.body_mut() = body::full(entry.body.clone());
        }
        response
    }

    /// `ResponseCache.get`: an old image comes at once, and a new one is made meanwhile.
    async fn get(self: &Arc<Self>, params: &Params, load: Load) -> Outcome {
        let key = key(params);
        let old = self.kept(&key).await;
        match old {
            Some(entry) if entry.is_stale() => {
                drop(self.start(key, params, Some(entry.clone()), load));
                Ok((entry, Found::Stale))
            }
            Some(entry) => Ok((entry, Found::Hit)),
            None => {
                let mut made = self.start(key, params, None, load);
                let gone = || Failure::Broken("nobody makes it any more".into());
                let made = made.wait_for(Option::is_some).await;
                made.ok()
                    .and_then(|made| made.clone())
                    .unwrap_or_else(|| Err(gone()))
            }
        }
    }

    async fn kept(&self, key: &str) -> Option<Entry> {
        let entry = self.cache.as_ref()?.get(key).await?;
        // The images stay after a build, and the permission may not (`next start` does not look).
        let is_allowed = entry.format != Format::Svg || self.rules.settings().allow_svg;
        is_allowed.then_some(entry)
    }

    fn running(&self) -> MutexGuard<'_, HashMap<String, watch::Receiver<Option<Outcome>>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes an image, unless somebody does already. The work goes on when the client leaves: the next
    /// one gets its result.
    fn start(
        self: &Arc<Self>,
        key: String,
        params: &Params,
        old: Option<Entry>,
        load: Load,
    ) -> watch::Receiver<Option<Outcome>> {
        let mut running = self.running();
        if let Some(made) = running.get(&key) {
            return made.clone();
        }
        if running.len() >= MOST_RUNNING {
            let text = "Too many images are being made".to_owned();
            let failure = Failure::Told(StatusCode::SERVICE_UNAVAILABLE, text);
            return watch::channel(Some(Err(failure))).1;
        }
        let (send, receive) = watch::channel(None);
        running.insert(key.clone(), receive.clone());
        drop(running);
        let (images, params) = (Arc::clone(self), params.clone());
        tokio::spawn(log::of(log::app(), async move {
            // Also after a panic nobody may wait for this one.
            let _done = Done(&images, &key);
            let making = images.make(&key, &params, old, load);
            if let Some(outcome) = images.stop.run_until_cancelled(making).await {
                let _ = send.send(Some(outcome));
            }
        }));
        receive
    }

    async fn make(&self, key: &str, params: &Params, old: Option<Entry>, load: Load) -> Outcome {
        if old.is_none()
            && let Some(entry) = self.kept(key).await
            && !entry.is_stale()
        {
            // Somebody finished it between our look and now.
            return Ok((entry, Found::Hit));
        }
        let made = async {
            let source = load().await?;
            self.optimize(params, source, old.as_ref()).await
        };
        let (head, format, body) = match made.await {
            Ok(made) => made,
            Err(failure) => {
                if let Some(mut old) = old {
                    complain(format_args!(
                        "cannot make the image {} again: {failure:?}",
                        shown_href(&params.source.href)
                    ));
                    // `retainPreviousCacheEntry`: soon again.
                    old.head.max_age = old.head.max_age.clamp(3, 30);
                    old.head.expire_at = self.expire_at(old.head.max_age);
                    self.keep(key, &old).await;
                }
                return Err(failure);
            }
        };
        let entry = Entry { head, format, body };
        self.keep(key, &entry).await;
        Ok((entry, Found::Miss))
    }

    async fn keep(&self, key: &str, entry: &Entry) {
        if let Some(cache) = &self.cache
            && let Err(e) = cache.set(key, entry.clone()).await
        {
            complain(format_args!("cannot keep an image: {e}"));
        }
    }

    fn expire_at(&self, max_age: i64) -> i64 {
        let seconds = max_age.max(self.rules.settings().minimum_cache_ttl);
        now().saturating_add(seconds.saturating_mul(1000))
    }

    /// `Log.warnOnce`: also a site with millions of images must not fill the memory.
    fn say_once(&self, href: &str) {
        const MOST: usize = 1000;
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        if said.len() < MOST && said.insert(href.to_owned()) {
            let href = shown_href(href);
            complain(format_args!(
                "The requested resource \"{href}\" is an animated image so it will not be optimized. Consider adding the \"unoptimized\" property to the <Image>."
            ));
        }
    }

    /// `imageOptimizer`
    async fn optimize(
        &self,
        params: &Params,
        source: Source,
        old: Option<&Entry>,
    ) -> Result<(Head, Format, Bytes), Failure> {
        let settings = self.rules.settings();
        let own_age = max_age(&source.cache_control);
        let age = own_age.max(settings.minimum_cache_ttl);
        let head = |max_age, etag, upstream_etag, format: Format| Head {
            max_age,
            expire_at: self.expire_at(max_age),
            etag,
            upstream_etag,
            extension: format.extension().to_owned(),
        };
        let Source {
            body, etag, permit, ..
        } = source;
        // Hashing a large image takes a while.
        let (allow_svg, wanted, most) =
            (settings.allow_svg, params.format, settings.max_input_pixels);
        let look = {
            let body = body.clone();
            move || {
                let etag = etag.unwrap_or_else(|| hash(&body));
                (etag, plan(&body, wanted, allow_svg))
            }
        };
        let (upstream, plan) = tokio::task::spawn_blocking(look).await?;
        // `getPreviouslyCachedImageOrNull`: the source is the same, and so would be the result.
        if let Some(old) = old
            && old.head.upstream_etag != old.head.etag
            && old.head.upstream_etag == upstream
        {
            let age = if old.head.max_age == 0 {
                age
            } else {
                old.head.max_age
            };
            let head = head(age, old.head.etag.clone(), upstream, old.format);
            return Ok((head, old.format, old.body.clone()));
        }
        let job = match plan {
            Err(why) => {
                complain(format_args!(
                    "the image {}: {why}",
                    shown_href(&params.source.href)
                ));
                return Err(Failure::Told(StatusCode::BAD_REQUEST, why));
            }
            Ok(Plan::AsIs(format)) => {
                if matches!(format, Format::Gif | Format::Png | Format::Webp) {
                    self.say_once(&params.source.href);
                }
                return Ok((head(age, upstream.clone(), upstream, format), format, body));
            }
            Ok(Plan::Make { from, to }) => next_rs_image::Job {
                from,
                to,
                width: params.width,
                quality: params.quality,
                max_input_pixels: most,
                mozjpeg: settings.mozjpeg,
                seconds: settings.timeout_in_seconds,
                threads: self.optimizer.threads,
            },
        };
        let made = self.optimizer.run(body.clone(), &job).await;
        drop(permit);
        match made {
            Ok(made) => Ok((head(age, hash(&made), upstream, job.to), job.to, made)),
            Err(e) => {
                // The original is better than nothing.
                complain(format_args!(
                    "cannot optimize the image {}, so it goes out as it is: {e}",
                    shown_href(&params.source.href)
                ));
                let age = settings.minimum_cache_ttl;
                let mut head = head(age, upstream.clone(), upstream, job.from);
                if e.is_short {
                    // `next start` has no process that a signal could end.
                    head.max_age = AGAIN;
                    head.expire_at = now() + AGAIN * 1000;
                }
                Ok((head, job.from, body))
            }
        }
    }
}

/// Removes an image from those that are being made.
struct Done<'a>(&'a Images, &'a str);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.running().remove(self.1);
    }
}

/// `getCacheKey`
fn key(params: &Params) -> String {
    let format = params.format.map_or("", Format::mime);
    let parts = [
        VERSION,
        &params.source.href,
        &params.width.to_string(),
        &params.quality.to_string(),
        format,
    ];
    let mut hash = Sha256::new();
    for part in parts {
        // The length keeps two parts apart.
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    base64(&hash.finalize(), false)
}

/// `getImageEtag`
fn hash(image: &[u8]) -> String {
    base64(&Sha256::digest(image), false)
}

/// Base64 for URLs, or the standard form with `=` at the end.
fn base64(bytes: &[u8], is_standard: bool) -> String {
    let letters: &[u8; 64] = if is_standard {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    };
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let byte = |i: usize| u32::from(group.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..=group.len() {
            out.push(char::from(letters[(bits >> (18 - 6 * i) & 63) as usize]));
        }
        if is_standard {
            out.extend(std::iter::repeat_n('=', 3 - group.len()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn cac_7_an_answer_that_never_comes_does_not_block_the_image() {
        let never = std::future::pending::<std::io::Result<Response<Body>>>();
        let e = answered(never).await.expect_err("late");
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn sec_8_the_images_in_the_making_have_a_limit() {
        let settings = serde_json::from_value(serde_json::json!({
            "widths": [64], "formats": [], "minimumCacheTtl": 0, "domains": [], "remotePatterns": [],
            "maximumRedirects": 0, "maximumResponseBody": 1000, "allowLocalIp": false,
            "allowSvg": false, "contentSecurityPolicy": "", "contentDisposition": "",
            "maxInputPixels": 0, "timeoutInSeconds": 0, "mozjpeg": true, "keep": false,
        }));
        let settings = settings.expect("settings");
        let images = Images::new(settings, "", Path::new("/"), PathBuf::new());
        let images = Arc::new(images);
        let query = |name: &str| {
            [("url", name), ("w", "64"), ("q", "75")].map(|(k, v)| (k.into(), v.into()))
        };
        let start = |name: &str| {
            let params = images.rules.check(&query(name), "").expect("allowed");
            let load: Load = Box::new(|| Box::pin(std::future::pending()));
            images.start(name.into(), &params, None, load)
        };
        for n in 0..MOST_RUNNING {
            assert!(start(&format!("/{n}")).borrow().is_none());
        }
        let refused = start("/more").borrow().clone();
        assert!(matches!(refused, Some(Err(Failure::Told(status, _))) if status == 503));
        // Who wants one of the others still waits for it.
        assert!(start("/7").borrow().is_none());
        assert_eq!(images.running().len(), MOST_RUNNING);
    }

    #[test]
    fn sec_1_the_log_has_no_secret_of_an_address() {
        for (href, expected) in [
            (
                "https://me:pw@a.test/x.png?sign=1#y",
                "https://a.test/x.png?...",
            ),
            ("https://a.test/x.png", "https://a.test/x.png"),
            ("/photo.jpg?sign=1", "/photo.jpg?..."),
            ("/photo.jpg", "/photo.jpg"),
        ] {
            assert_eq!(shown_href(href), expected);
        }
    }

    #[test]
    fn cac_7_base64_is_that_of_node() {
        // `Buffer.from(text).toString('base64url')` and `'base64'`
        for (text, url, standard) in [
            ("", "", ""),
            ("W/\"a\"", "Vy8iYSI", "Vy8iYSI="),
            ("user:pä?>", "dXNlcjpww6Q_Pg", "dXNlcjpww6Q/Pg=="),
            ("abc", "YWJj", "YWJj"),
        ] {
            assert_eq!(base64(text.as_bytes(), false), url);
            assert_eq!(base64(text.as_bytes(), true), standard);
        }
    }
}
