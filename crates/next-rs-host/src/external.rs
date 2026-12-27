//! Rewrites to another server: `proxyRequest` (`server/lib/router-utils/proxy-request.ts`).

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri, header,
};
use hyper::body::Body as _;
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use next_rs_supervisor::log;
use tokio::net::lookup_host;
use tokio::time::{Instant, Sleep, sleep, timeout};
use url::{Position, Url};

use crate::body::{self, BadBody, Body, Error, RequestBody};
use crate::headers::remove_hop_by_hop;
use crate::middleware::KeepsCookies;
use crate::remote::{self, Stream};

const FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");

/// Connects to any server.
#[derive(Clone)]
struct Dial {
    silence: Option<Duration>,
}

impl tower_service::Service<Uri> for Dial {
    type Response = Socket;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Socket>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let silence = self.silence;
        Box::pin(async move {
            let host = uri.host().unwrap_or_default();
            let is_secure = uri.scheme_str() == Some("https");
            let port = uri.port_u16().unwrap_or(if is_secure { 443 } else { 80 });
            let opening = async {
                let name = host.trim_start_matches('[').trim_end_matches(']');
                let addresses: Vec<_> = lookup_host((name, port)).await?.collect();
                remote::open(&addresses, is_secure.then_some(host)).await
            };
            let stream = match silence {
                Some(most) => timeout(most, opening).await??,
                None => opening.await?,
            };
            Ok(Socket {
                stream: TokioIo::new(stream),
                late: silence.map(|most| (most, Box::pin(sleep(most)))),
            })
        })
    }
}

/// A connection that ends when nothing moves on it for some time.
struct Socket {
    stream: TokioIo<Box<dyn Stream>>,
    late: Option<(Duration, Pin<Box<Sleep>>)>,
}

impl Socket {
    /// Moves the limit when something happened, and says when it is over.
    fn watch<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let Some((most, late)) = &mut self.late else {
            return result;
        };
        if result.is_ready() {
            late.as_mut().reset(Instant::now() + *most);
            return result;
        }
        if late.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    }
}

impl Connection for Socket {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}

impl Read for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.watch(cx, result)
    }
}

impl Write for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.watch(cx, result)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub struct External(Client<Dial, RequestBody>);

impl External {
    /// `silence` is `experimental.proxyTimeout`.
    pub fn new(silence: Option<Duration>) -> Self {
        let client = Client::builder(TokioExecutor::new())
            // A new connection for each request, as in `next start`. The other server may close an idle one
            // at any time, and a request that is lost then cannot always be sent again.
            .pool_max_idle_per_host(0)
            // `maxHeadersCount` of Node.
            .http1_max_headers(2000)
            .build(Dial { silence });
        Self(client)
    }

    /// Sends the request to `url`, and gives the answer with `headers`, of which those of the other
    /// server replace the ones with the same name.
    pub async fn send(
        &self,
        request: Request<RequestBody>,
        url: &Url,
        mut headers: HeaderMap,
    ) -> Result<Response<Body>, Error> {
        let (mut parts, body) = request.into_parts();
        remove_hop_by_hop(&mut parts.headers);
        parts.headers.remove(header::EXPECT);
        let close = HeaderValue::from_static("close");
        parts.headers.insert(header::CONNECTION, close);
        // `changeOrigin`
        let host = HeaderValue::from_str(&url[Position::BeforeHost..Position::AfterPort])?;
        let asked = parts.headers.insert(header::HOST, host);
        let asked = asked.unwrap_or(HeaderValue::from_static(""));
        parts.headers.insert(FORWARDED_HOST, asked);
        if !parts.headers.contains_key(header::CONTENT_LENGTH) {
            if !body.is_end_stream() {
                // The client gave no length. After middleware we know it, but `next start` still
                // sends the body as it came.
                let chunked = HeaderValue::from_static("chunked");
                parts.headers.insert(header::TRANSFER_ENCODING, chunked);
            } else if matches!(parts.method, Method::DELETE | Method::OPTIONS) {
                // `httpxy` says it of these two, as most servers want to know.
                let none = HeaderValue::from_static("0");
                parts.headers.insert(header::CONTENT_LENGTH, none);
            }
        }
        parts.version = http::Version::HTTP_11;
        let keeps_cookies = parts.extensions.remove::<KeepsCookies>().is_some();
        parts.uri = Uri::builder()
            .scheme(url.scheme())
            .authority(&url[Position::BeforeHost..Position::AfterPort])
            .path_and_query(&url[Position::BeforePath..Position::AfterQuery])
            .build()?;
        match self.0.request(Request::from_parts(parts, body)).await {
            Ok(response) => {
                let (mut parts, body) = response.into_parts();
                remove_hop_by_hop(&mut parts.headers);
                for name in parts.headers.keys() {
                    if !(keeps_cookies && name == header::SET_COOKIE) {
                        headers.remove(name);
                    }
                }
                // `extend` would replace the cookies.
                for (name, value) in &parts.headers {
                    headers.append(name, value.clone());
                }
                parts.headers = headers;
                Ok(Response::from_parts(parts, body::incoming(body, ())))
            }
            // The client is at fault.
            Err(e) if body::causes(&e).any(<dyn std::error::Error>::is::<BadBody>) => Err(e.into()),
            Err(e) => {
                let causes: Vec<String> = body::causes(&e).map(ToString::to_string).collect();
                let place = &url[..Position::AfterPath];
                log::error(format_args!("a rewrite to {place}: {}", causes.join(": ")));
                let mut response = Response::new(body::full("Internal Server Error"));
                *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                *response.headers_mut() = headers;
                Ok(response)
            }
        }
    }
}
