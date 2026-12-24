//! Listens, accepts and stops.

use std::convert::Infallible;
use std::error::Error;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use next_rs_protocol::Manifest;
use next_rs_router::Router;
use next_rs_supervisor::{Supervisor, log};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::forwarded::Network;
use crate::proxy::Proxy;
use crate::service::{Revalidated, Service, Settings};

/// How to serve one build.
pub struct Options {
    pub address: SocketAddr,
    /// The host name that the app sees in `request.url`. As in `next start`, it is never the Host
    /// header of the client.
    pub hostname: String,
    /// Proxies whose `x-forwarded-*` headers count.
    pub trusted_proxies: Vec<Network>,
    /// The time that a client gets to send a whole request (SEC-8).
    pub request_timeout: Duration,
    /// The time that open requests and background work get when the server stops.
    pub drain_timeout: Duration,
    pub worker: next_rs_supervisor::Config,
}

/// The signal that stopped the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
}

impl Signal {
    /// `128 + signal`, as `next start` exits (`server/lib/start-server.ts`).
    #[must_use]
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Interrupt => 130,
            Self::Terminate => 143,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
        }
    }
}

/// After the drain timeout the connections close. The worker gets this long to notice and to
/// finish what does not depend on them.
const LAST_CALL: Duration = Duration::from_secs(1);

/// An IPv6 address needs brackets in a URL (`formatHostname`).
fn authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The variables that `startServer` sets (`server/lib/start-server.ts`): the real port, also for
/// port 0, and the address for requests of Next.js to itself, such as a redirect of a Server Action.
fn own_address(hostname: &str, port: u16) -> [(OsString, OsString); 2] {
    let host = match hostname {
        "0.0.0.0" => "localhost",
        "::" => "::1",
        name => name,
    };
    let origin = format!("http://{}", authority(host, port));
    [
        ("PORT".into(), port.to_string().into()),
        ("__NEXT_PRIVATE_ORIGIN".into(), origin.into()),
    ]
}

/// Serves `build` until SIGTERM or SIGINT, then finishes the open requests.
///
/// # Errors
///
/// Returns an error when the build cannot be used or the address is taken.
pub async fn serve(build: &Path, options: Options) -> Result<Signal, Box<dyn Error>> {
    let manifest = Manifest::load(build)?;
    let router = Router::new(manifest.router_config())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let listener = TcpListener::bind(options.address)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", options.address))?;
    let address = listener.local_addr()?;
    let port = address.port();
    let mut worker = options.worker;
    worker.env.extend(own_address(&options.hostname, port));
    let revalidated = Revalidated::default();
    let supervisor = {
        let revalidated = Arc::clone(&revalidated);
        Arc::new(Supervisor::new(worker, move |tag| {
            revalidated
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(tag.to_owned());
        })?)
    };
    let service = Arc::new(Service::new(
        manifest,
        router,
        Proxy::new(Arc::clone(&supervisor)),
        revalidated,
        Settings {
            trusted: options.trusted_proxies,
            request_timeout: options.request_timeout,
            authority: authority(&options.hostname, port),
            port,
        },
    ));
    log::info(format_args!("ready on http://{address}"));

    let mut http = hyper::server::conn::http1::Builder::new();
    // The time to send the headers, also on an idle connection.
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_mins(1))
        // `maxHeadersCount` of Node.
        .max_headers(2000);
    let graceful = GracefulShutdown::new();
    let abort = CancellationToken::new();
    let signal = loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    // Out of file descriptors, for example. Others can finish meanwhile.
                    log::error(format_args!("cannot accept a connection: {e}"));
                    sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = terminate.recv() => break Signal::Terminate,
            _ = interrupt.recv() => break Signal::Interrupt,
        };
        // Small parts of a stream must leave at once.
        let _ = stream.set_nodelay(true);
        let service = Arc::clone(&service);
        let connection = http.serve_connection(
            TokioIo::new(stream),
            service_fn(move |request| {
                let service = Arc::clone(&service);
                async move { Ok::<_, Infallible>(service.handle(request, peer).await) }
            }),
        );
        let connection = graceful.watch(connection);
        let abort = abort.clone();
        tokio::spawn(async move {
            tokio::select! {
                // The client went away, or sent something that is not HTTP. Neither is our error.
                _ = connection => {}
                () = abort.cancelled() => {}
            }
        });
    };
    drop(listener);
    supervisor.signal(signal.name());
    // One deadline for the requests and for the worker.
    let deadline = Instant::now() + options.drain_timeout;
    if timeout_at(deadline, graceful.shutdown()).await.is_err() {
        log::error(format_args!("some requests did not finish in time"));
        abort.cancel();
    }
    // With the last connection to the worker closed, it has nothing to wait for but its own work.
    drop(service);
    supervisor
        .stop(deadline.max(Instant::now() + LAST_CALL))
        .await;
    Ok(signal)
}
