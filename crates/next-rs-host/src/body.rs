//! The response body: complete bytes, a file, or a stream from the worker.

use std::fmt;
use std::future::Future as _;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Bytes, BytesMut};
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
pub enum RequestBody {
    #[default]
    Empty,
    /// What the client sends, and when it is too late.
    Client(Incoming, Pin<Box<Sleep>>),
    /// What it sent.
    Kept(Bytes),
}

impl RequestBody {
    /// What the client sends, which must arrive before `deadline` (SEC-8). The response has no limit.
    pub fn new(body: Incoming, deadline: Instant) -> Self {
        if body.is_end_stream() {
            return Self::Empty;
        }
        Self::Client(body, Box::pin(sleep_until(deadline)))
    }

    /// Reads all of it, to send it more than once, and says whether it is longer than `most`. Then only
    /// the start of it is kept.
    pub async fn keep(mut self, most: usize) -> Result<(Bytes, bool), Error> {
        if let Self::Kept(bytes) = self {
            return Ok((bytes, false));
        }
        let (mut kept, mut is_longer) = (BytesMut::new(), false);
        while let Some(frame) = self.frame().await {
            let Ok(data) = frame?.into_data() else {
                continue;
            };
            let left = most - kept.len();
            is_longer |= data.len() > left;
            kept.extend_from_slice(&data[..data.len().min(left)]);
        }
        Ok((kept.freeze(), is_longer))
    }
}

impl HttpBody for RequestBody {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        let (body, late) = match &mut *self {
            Self::Empty => return Poll::Ready(None),
            Self::Client(body, late) => (body, late),
            Self::Kept(bytes) => {
                let bytes = std::mem::take(bytes);
                return Poll::Ready((!bytes.is_empty()).then(|| Ok(Frame::data(bytes))));
            }
        };
        if let Poll::Ready(frame) = Pin::new(body).poll_frame(cx) {
            return Poll::Ready(frame.map(|f| f.map_err(|e| BadBody::Broken(e).into())));
        }
        ready!(late.as_mut().poll(cx));
        Poll::Ready(Some(Err(BadBody::TooSlow.into())))
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Client(body, _) => body.is_end_stream(),
            Self::Kept(bytes) => bytes.is_empty(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Empty => SizeHint::with_exact(0),
            Self::Client(body, _) => body.size_hint(),
            Self::Kept(bytes) => SizeHint::with_exact(bytes.len() as u64),
        }
    }
}
