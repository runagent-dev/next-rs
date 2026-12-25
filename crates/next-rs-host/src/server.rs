//! Listens, accepts and stops.

use std::convert::Infallible;
use std::error::Error;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use next_rs_protocol::Manifest;
use next_rs_router::Router;
use next_rs_supervisor::{AfterSignal, Supervisor, log};
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal as UnixSignal, SignalKind, signal};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::forwarded::Network;
use crate::proxy::Proxy;
use crate::service::{self, Revalidated, Service, Settings};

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
    /// This program. With `next_rs_image::COMMAND` it makes one image (SEC-7).
    pub program: PathBuf,
}

/// The signal that stopped the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Interrupt,
    Terminate,
}

impl Signal {
    /// `128 + signal`, as `next start` exits (`server/lib/start-server.ts`).
    fn exit_code(self) -> u8 {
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

struct Signals {
    terminate: UnixSignal,
    interrupt: UnixSignal,
    /// `NEXT_MANUAL_SIG_HANDLE`
    manual: bool,
    drain_timeout: Duration,
    /// The signal that the app handles now, and how long it may take.
    asked: Option<(Signal, Instant)>,
}

impl Signals {
    /// Waits until the server has to stop, and gives its exit code. The caller may drop the future and
    /// ask again.
    async fn next(&mut self, supervisor: &Supervisor) -> u8 {
        loop {
            let asked = self.asked;
            let app = async {
                let Some((signal, until)) = asked else {
                    return std::future::pending().await;
                };
                match timeout_at(until, supervisor.after_signal()).await {
                    Ok(AfterSignal::Exited(code)) => code,
                    Ok(AfterSignal::Unhandled) | Err(_) => signal.exit_code(),
                }
            };
            let signal = tokio::select! {
                _ = self.terminate.recv() => Signal::Terminate,
                _ = self.interrupt.recv() => Signal::Interrupt,
                code = app => return code,
            };
            supervisor.signal(signal.name());
            // Without a worker there is no app that could do anything.
            if !self.manual || supervisor.current().is_none() {
                return signal.exit_code();
            }
            let until = Instant::now() + self.drain_timeout;
            self.asked.get_or_insert((signal, until));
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

/// Serves `build` until SIGTERM or SIGINT, then finishes the open requests. Gives the exit code.
///
/// With `NEXT_MANUAL_SIG_HANDLE` a signal goes to the app and the server goes on, until the app ends
/// its process or the drain timeout is over.
///
/// # Errors
///
/// Returns an error when the build cannot be used or the address is taken.
pub async fn serve(build: &Path, options: Options) -> Result<u8, Box<dyn Error>> {
    let manifest = Manifest::load(build)?;
    let router = Router::new(manifest.router_config())?;
    let mut signals = Signals {
        terminate: signal(SignalKind::terminate())?,
        interrupt: signal(SignalKind::interrupt())?,
        manual: options.worker.manual_signals,
        drain_timeout: options.drain_timeout,
        asked: None,
    };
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
        // An app can revalidate any number of names. Only those of our pages mean something here.
        let known = service::tags(&manifest);
        Arc::new(Supervisor::new(worker, move |tag| {
            if known.contains(tag) {
                revalidated
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(tag.to_owned());
            }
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
            build: build.to_owned(),
            program: options.program,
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
    let code = loop {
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
            code = signals.next(&supervisor) => break code,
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
    // One deadline for the requests and for the worker.
    let deadline = Instant::now() + options.drain_timeout;
    if timeout_at(deadline, graceful.shutdown()).await.is_err() {
        log::error(format_args!("some requests did not finish in time"));
        abort.cancel();
    }
    // With the last connection to the worker closed, it has nothing to wait for but its own work.
    service.stop();
    drop(service);
    let own = supervisor
        .stop(deadline.max(Instant::now() + LAST_CALL))
        .await;
    Ok(own.unwrap_or(code))
}
