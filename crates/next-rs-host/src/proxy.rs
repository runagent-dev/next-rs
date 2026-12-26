//! Sends requests to the worker over its Unix socket and streams the answers back.

use std::future::Future;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::uri::PathAndQuery;
use http::{HeaderValue, Request, Response, Uri, header};
use hyper::body::{Body as _, Frame, SizeHint};
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use next_rs_supervisor::{Supervisor, Worker};
use tokio::net::UnixStream;
use tokio::time::sleep;

use crate::body::{self, Body, Error, RequestBody};
use crate::headers::remove_hop_by_hop;

/// Connects to one worker, whatever the URL.
#[derive(Clone)]
struct Connect(Arc<PathBuf>);

impl tower_service::Service<Uri> for Connect {
    type Response = Socket;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Socket, std::io::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _: Uri) -> Self::Future {
        let path = Arc::clone(&self.0);
        Box::pin(async move {
            let mut pause = Duration::from_millis(1);
            loop {
                match UnixStream::connect(&*path).await {
                    Ok(stream) => return Ok(Socket(TokioIo::new(stream))),
                    // The worker is busy, and its queue of new connections is full. Nothing is
                    // sent yet. When the client gives up, this future goes away.
                    Err(e) if e.kind() == ErrorKind::WouldBlock => sleep(pause).await,
                    Err(e) => return Err(e),
                }
                pause = (pause * 2).min(Duration::from_millis(50));
            }
        })
    }
}

/// A `UnixStream` with the trait that the client's pool asks for.
struct Socket(TokioIo<UnixStream>);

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
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl Write for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, bufs)
    }
}

/// A body that comes back when nobody read it: a request whose connection fails goes to the next
/// worker, whole.
struct Returning {
    body: Option<RequestBody>,
    read: bool,
    back: Arc<Mutex<Option<RequestBody>>>,
}

impl Drop for Returning {
    fn drop(&mut self) {
        if !self.read {
            *self.back.lock().unwrap_or_else(PoisonError::into_inner) = self.body.take();
        }
    }
}

impl hyper::body::Body for Returning {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        self.read = true;
        match &mut self.body {
            Some(body) => Pin::new(body).poll_frame(cx),
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.body.as_ref().is_none_or(RequestBody::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        self.body.as_ref().map_or_default(RequestBody::size_hint)
    }
}

type Http = Client<Connect, Returning>;

/// Whether the socket of the worker is not there any more.
fn is_missing(error: &(dyn std::error::Error + 'static)) -> bool {
    body::causes(error)
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == ErrorKind::NotFound)
}

pub struct Proxy {
    supervisor: Arc<Supervisor>,
    /// The connections of the current worker, by its generation.
    client: Mutex<Option<(u64, Http)>>,
}

impl Proxy {
    pub fn new(supervisor: Arc<Supervisor>) -> Self {
        Self {
            supervisor,
            client: Mutex::new(None),
        }
    }

    fn client(&self, worker: &Worker) -> Http {
        // A panic elsewhere cannot leave the pair half written.
        let mut slot = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        match &*slot {
            Some((generation, client)) if *generation == worker.generation => client.clone(),
            _ => {
                let client = Client::builder(TokioExecutor::new())
                    // The timer closes what a burst leaves, after at most 5 idle seconds, as
                    // `keepAliveTimeout` of Node. It looks once in each such time, so a connection can
                    // stay for twice as long.
                    .pool_timer(TokioTimer::new())
                    .pool_idle_timeout(Duration::from_millis(2500))
                    // `maxHeadersCount` of Node. The default is 100.
                    .http1_max_headers(2000)
                    .build(Connect(Arc::new(worker.socket.clone())));
                *slot = Some((worker.generation, client.clone()));
                client
            }
        }
    }

    /// Closes the connections that no request uses.
    pub fn disconnect(&self) {
        let mut slot = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = None;
    }

    /// Sends `request` to the worker, which starts first when it is asleep. When the client goes
    /// away, the caller drops this future or the body; that closes the connection to the worker,
    /// and Next.js aborts the request (RTE-5).
    pub async fn send(
        &self,
        request: Request<RequestBody>,
        target: PathAndQuery,
    ) -> Result<Response<Body>, Error> {
        let (mut parts, mut body) = request.into_parts();
        // Without a length, HTTP/1.1 needs to hear that there is a body, whatever the method.
        if !body.is_end_stream() && !parts.headers.contains_key(header::CONTENT_LENGTH) {
            let chunked = HeaderValue::from_static("chunked");
            parts.headers.insert(header::TRANSFER_ENCODING, chunked);
        }
        parts.version = http::Version::HTTP_11;
        parts.uri = Uri::builder()
            .scheme("http")
            .authority("worker")
            .path_and_query(target)
            .build()?;
        // A worker that just crashed may still count as ready for a moment. Nothing was sent when
        // the connection fails, so the request can try the next worker.
        let mut retries = 3;
        // Until the answer is sent whole: an app with an open stream does not sleep.
        let busy = self.supervisor.busy();
        loop {
            let worker = self.supervisor.worker(&busy).await?;
            let back = Arc::new(Mutex::new(None));
            let returning = Returning {
                body: Some(body),
                read: false,
                back: Arc::clone(&back),
            };
            let request = Request::from_parts(parts.clone(), returning);
            match self.client(&worker).request(request).await {
                Ok(response) => {
                    let (mut parts, body) = response.into_parts();
                    remove_hop_by_hop(&mut parts.headers);
                    return Ok(Response::from_parts(parts, body::incoming(body, busy)));
                }
                Err(e) if e.is_connect() => {
                    if is_missing(&e) {
                        self.supervisor.lost(worker.generation);
                    }
                    let unread = back.lock().unwrap_or_else(PoisonError::into_inner).take();
                    match unread {
                        Some(unread) if retries > 0 => body = unread,
                        _ => return Err(e.into()),
                    }
                    retries -= 1;
                    sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
