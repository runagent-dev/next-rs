//! The response body: complete bytes, a file, or a stream from the worker.

use std::fmt;
use std::future::Future as _;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use futures_util::TryStreamExt as _;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt as _, Empty, Full, StreamBody};
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use tokio::io::AsyncRead;
use tokio::time::{Instant, Sleep, sleep_until};
use tokio_util::io::ReaderStream;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Body = UnsyncBoxBody<Bytes, Error>;

/// An error and what caused it.
pub fn causes<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(error), |e| e.source())
}

const CHUNK: usize = 64 * 1024;

pub fn empty() -> Body {
    Empty::new().map_err(|e| match e {}).boxed_unsync()
}

pub fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into())
        .map_err(|e| match e {})
        .boxed_unsync()
}

pub fn reader(reader: impl AsyncRead + Send + 'static) -> Body {
    let stream = ReaderStream::with_capacity(reader, CHUNK);
    StreamBody::new(stream.map_ok(Frame::data).map_err(Into::into)).boxed_unsync()
}

/// An answer of the worker. `kept` lives as long as the body.
pub fn incoming(body: Incoming, kept: impl Send + 'static) -> Body {
    body.map_err(move |e| {
        let _ = &kept;
        e.into()
    })
    .boxed_unsync()
}

/// Why the body of a request ended early. The client is at fault, not the app.
#[derive(Debug)]
pub enum BadBody {
    TooSlow,
    Broken(hyper::Error),
}

impl fmt::Display for BadBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooSlow => f.write_str("the client took too long to send the request"),
            Self::Broken(e) => write!(f, "the client did not send the whole request: {e}"),
        }
    }
}

impl std::error::Error for BadBody {}

/// The body of a request.
#[derive(Default)]
pub struct RequestBody(Option<(Incoming, Pin<Box<Sleep>>)>);

impl RequestBody {
    /// What the client sends, which must arrive before `deadline` (SEC-8). The response has no limit.
    pub fn new(body: Incoming, deadline: Instant) -> Self {
        Self((!body.is_end_stream()).then(|| (body, Box::pin(sleep_until(deadline)))))
    }
}

impl HttpBody for RequestBody {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        let Some((body, late)) = &mut self.0 else {
            return Poll::Ready(None);
        };
        if let Poll::Ready(frame) = Pin::new(body).poll_frame(cx) {
            return Poll::Ready(frame.map(|f| f.map_err(|e| BadBody::Broken(e).into())));
        }
        ready!(late.as_mut().poll(cx));
        Poll::Ready(Some(Err(BadBody::TooSlow.into())))
    }

    fn is_end_stream(&self) -> bool {
        self.0.as_ref().is_none_or(|(body, _)| body.is_end_stream())
    }

    fn size_hint(&self) -> SizeHint {
        let body = self.0.as_ref();
        body.map_or_else(|| SizeHint::with_exact(0), |(body, _)| body.size_hint())
    }
}
