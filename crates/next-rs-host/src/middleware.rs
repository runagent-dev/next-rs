//! Runs middleware in the worker and does with its answer what the route `middleware` of
//! `resolve-routes.ts` does. The worker returns the answer as it is.

use std::collections::BTreeMap;

use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, header};
use next_rs_router::{Paused, Resolution, encode_query};
use next_rs_supervisor::log;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use url::{Host, Position, Url};

use crate::body::{Body, Error, RequestBody};
use crate::headers::{INVOKE, remove_hop_by_hop, text};
use crate::rsc;
use crate::service::{Service, VARY_RSC, for_worker, original_path, redirect};

const OVERRIDE: &str = "x-middleware-override-headers";
const REQUEST: &str = "x-middleware-request-";
const REWRITE: &str = "x-middleware-rewrite";
const NEXT: &str = "x-middleware-next";
const SET_COOKIE: &str = "x-middleware-set-cookie";
/// Of these the page and the client do not hear: `ipcForbiddenHeaders`, and what `resolve-routes.ts`
/// leaves out.
const DROPPED: [&str; 11] = [
    "accept-encoding",
    "keepalive",
    "keep-alive",
    "content-encoding",
    "transfer-encoding",
    "connection",
    "expect",
    "content-length",
    REWRITE,
    "x-middleware-redirect",
    "x-middleware-refresh",
];

/// How the turn of middleware ends.
pub enum Turn {
    /// With an answer for the client.
    Answer(Response<Body>),
    /// The request goes on, maybe with another address and other headers.
    Next(Request<RequestBody>, Box<Resolution>),
}

/// Of a request: middleware set cookies, and those that the page sets must not replace them.
#[derive(Clone)]
pub struct KeepsCookies(pub Vec<HeaderValue>);

/// What the worker says in the header `x-next-rs`. A character of a header stands for one byte.
#[derive(Deserialize)]
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    /// `rewriteLocaleWasInferred`
    #[serde(default)]
    inferred: bool,
}

/// Whether the address is one of data for the Pages Router, of whatever build.
pub fn is_data(url: &Url, base_path: &str) -> bool {
    let path = url.path().strip_prefix(base_path);
    path.is_some_and(|p| p.starts_with("/_next/data/") && p.strip_suffix(".json").is_some())
}

/// The bytes of a value as JavaScript has it.
fn value(text: &str) -> Option<HeaderValue> {
    let bytes: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(c).ok()).collect();
    HeaderValue::from_bytes(&bytes?).ok()
}

impl Service {
    pub async fn middleware(
        &self,
        request: Request<RequestBody>,
        mut paused: Paused,
    ) -> Result<Turn, Error> {
        let Some(middleware) = &self.manifest.middleware else {
            // Never go on: it may be what checks the login.
            return Err("the build has rules for middleware, and no middleware".into());
        };
        let url = paused.url();
        // `runMiddleware` puts the locale before a path that has it already, and `NextURL` takes one off.
        let locale = paused.locale().map(|l| format!("/{}", l.name));
        let seen = &url[Position::BeforePath..Position::AfterQuery];
        let message = serde_json::json!({
            "middleware": locale.unwrap_or_default() + seen,
            "authority": self.settings.authority,
            "locale": paused.locale().map(|l| &l.name),
            "defaultLocale": paused.locale().map(|l| &l.default),
        });
        // `initURL`
        let proto = text(request.headers(), "x-forwarded-proto");
        let is_https = proto.is_some_and(|p| p.contains("https"));
        let scheme = if is_https { "https" } else { "http" };
        let address = original_path(&request);
        let init = Url::parse(&format!("{scheme}://{}", self.settings.authority))?;
        let init = with_local_name(init.join(address.as_str())?);

        let is_rsc = rsc::is_rsc(request.headers());

        // Both read the whole body: the middleware and the page.
        let (mut parts, body) = request.into_parts();
        let limit = middleware.body_limit;
        let (body, is_longer) = body.keep(limit).await?;
        if is_longer {
            log::error(format_args!(
                "{}: the body of the request is longer than {limit} bytes, and only its start reaches the app (experimental.proxyClientMaxBodySize)",
                parts.uri.path()
            ));
        }
        fit_length(&mut parts.headers, body.len());
        let mut own = Request::from_parts(parts.clone(), RequestBody::Kept(body.clone()));
        own.headers_mut().insert(INVOKE, for_worker(&message)?);
        let mut response = self.proxy.send(own, address).await?;
        let Some(answer) = response.headers_mut().remove(INVOKE) else {
            if let Some(redirect) = self.wrong_param_of_error(&init, &parts.headers) {
                return Ok(Turn::Answer(redirect?));
            }
            // The page for an error, which is not for next.config to change.
            // Without one, it is only a text.
            if is_rsc && self.manifest.error.run.is_some() {
                let vary = HeaderValue::from_static(VARY_RSC);
                response.headers_mut().append(header::VARY, vary);
            }
            return Ok(Turn::Answer(response));
        };
        let answer = percent_decode_str(answer.to_str()?).decode_utf8()?;
        let answer = serde_json::from_str(&answer)?;
        let Answer {
            status,
            headers,
            inferred,
        } = answer;
        let status = StatusCode::from_u16(status)?;
        let mut told = Told::new(headers);
        if let Some(cookies) = told.headers.get("set-cookie") {
            let cookies = cookies.iter().filter_map(|cookie| value(cookie));
            parts.extensions.insert(KeepsCookies(cookies.collect()));
        }
        told.change_request(&mut parts.headers);
        told.copy_to(paused.headers_mut(), &mut parts.headers);
        fit_length(&mut parts.headers, body.len());
        remove_hop_by_hop(&mut parts.headers);

        if let Some(to) = told.first(REWRITE) {
            let mut to = from_middleware(init.join(to)?, &init);
            let destination = relative(&to, &init);
            let shown = HeaderValue::from_str(destination)?;
            paused.headers_mut().insert(REWRITE, shown);
            if to.origin() != init.origin() {
                let request = Request::from_parts(parts, RequestBody::Kept(body));
                let headers = std::mem::take(paused.headers_mut());
                encode_query(&mut to, &init);
                let answer = self.external.send(request, &to, headers).await?;
                return Ok(Turn::Answer(answer));
            }
            self.router.middleware_rewrite(&mut paused, &to, inferred);
        }
        if let Some(to) = told.first("location") {
            // `allowedStatusCodes`
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                let to = from_middleware(init.join(to)?, &init);
                let mut response = redirect(relative(&to, &init), status)?;
                let headers = response.headers_mut();
                let own = std::mem::replace(headers, std::mem::take(paused.headers_mut()));
                // Its location and `Refresh` replace what is there.
                headers.extend(own);
                return Ok(Turn::Answer(response));
            }
        } else if told.first(REWRITE).is_some() || told.goes_on {
            let request = Request::from_parts(parts, RequestBody::Kept(body));
            let mut resolution = self.router.resume(paused, request.headers());
            if resolution.target.is_some() && status != StatusCode::OK {
                resolution.status.get_or_insert(status.as_u16());
            }
            return Ok(Turn::Next(request, Box::new(resolution)));
        }
        // Its own answer.
        *response.status_mut() = status;
        *response.headers_mut() = std::mem::take(paused.headers_mut());
        remove_hop_by_hop(response.headers_mut());
        Ok(Turn::Answer(response))
    }
}

/// `replayBodySize`: the length that the client gave may be more than what we kept.
fn fit_length(headers: &mut HeaderMap, length: usize) {
    if headers.contains_key(header::CONTENT_LENGTH) {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
}

/// `parseURL` of `next-url.ts`: `NextURL` gives this computer the name `localhost`. `next start` does not
/// know itself by that name when it listens on 127.0.0.1, and sends itself a request for each rewrite.
fn with_local_name(mut url: Url) -> Url {
    let is_local = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    if is_local {
        // It fails only for an address without a host.
        let _ = url.set_host(Some("localhost"));
    }
    url
}

/// The same for an address of its answer, when it is ours.
fn from_middleware(to: Url, init: &Url) -> Url {
    let local = with_local_name(to.clone());
    if local.origin() == init.origin() {
        local
    } else {
        to
    }
}

/// `getRelativeURL`
fn relative<'a>(url: &'a Url, base: &Url) -> &'a str {
    if url.origin() == base.origin() {
        &url[Position::BeforePath..]
    } else {
        url.as_str()
    }
}

/// The headers of an answer. Names are in small letters.
struct Told {
    headers: BTreeMap<String, Vec<String>>,
    /// It said `NextResponse.next()`.
    goes_on: bool,
}

impl Told {
    fn new(list: Vec<(String, String)>) -> Self {
        let mut headers = BTreeMap::<String, Vec<String>>::new();
        for (name, value) in list {
            headers.entry(name).or_default().push(value);
        }
        let mut told = Self {
            headers,
            goes_on: false,
        };
        told.goes_on = told.first(NEXT).is_some();
        told.headers.remove(NEXT);
        told
    }

    /// An empty value counts as none.
    fn first(&self, name: &str) -> Option<&str> {
        let value = self.headers.get(name)?.first()?;
        Some(value.as_str()).filter(|v| !v.is_empty())
    }

    /// `NextResponse.next({ request: { headers } })`: only the headers that it names stay.
    fn change_request(&mut self, request: &mut HeaderMap) {
        let Some(names) = self.first(OVERRIDE).map(str::to_owned) else {
            return;
        };
        self.headers.remove(OVERRIDE);
        let names: Vec<_> = names.split(',').map(str::trim).collect();
        request.clear();
        for name in names {
            let values = self.headers.remove(&format!("{REQUEST}{name}"));
            let Ok(name) = name.parse::<HeaderName>() else {
                continue;
            };
            for (i, value) in values.iter().flatten().filter_map(|v| value(v)).enumerate() {
                if i == 0 {
                    request.insert(name.clone(), value);
                } else {
                    request.append(name.clone(), value);
                }
            }
        }
    }

    /// The other headers are for the client, and for the page too.
    fn copy_to(&self, response: &mut HeaderMap, request: &mut HeaderMap) {
        for (name, values) in &self.headers {
            if DROPPED.contains(&name.as_str()) {
                continue;
            }
            let Ok(parsed) = name.parse::<HeaderName>() else {
                continue;
            };
            let values = values.iter().filter(|v| !v.is_empty());
            let values: Vec<_> = values.filter_map(|v| value(v)).collect();
            if values.is_empty() {
                continue;
            }
            let only_request = name == SET_COOKIE;
            for headers in [
                Some(&mut *request),
                (!only_request).then_some(&mut *response),
            ]
            .into_iter()
            .flatten()
            {
                headers.remove(&parsed);
                for value in &values {
                    headers.append(parsed.clone(), value.clone());
                }
            }
        }
    }
}
