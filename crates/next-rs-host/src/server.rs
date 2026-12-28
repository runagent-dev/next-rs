//! Listens, accepts and stops.

use std::convert::Infallible;
use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::Either;
use http::{Request, Response};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use next_rs_supervisor::{AfterSignal, log};
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal as UnixSignal, SignalKind, signal};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::admin::Socket;
use crate::apps::{Apps, Site};
use crate::body::Body;
use crate::forwarded::Network;
use crate::images;
use crate::shared::Redis;

/// One build to serve.
pub struct App {
    pub build: PathBuf,
    /// The names of the hosts that lead to it, in small letters. `None` for the only app of a server,
    /// which answers for every name.
    pub hosts: Option<Vec<String>>,
    pub worker: next_rs_supervisor::Config,
    /// Where the app shares its cache with other servers (CAC-8).
    pub redis: Option<Redis>,
}

/// How to serve.
pub struct Options {
    pub address: SocketAddr,
    /// The host name that an app sees in `request.url`. As in `next start`, it is never the Host
    /// header of the client.
    pub hostname: String,
    /// Proxies whose `x-forwarded-*` headers count.
    pub trusted_proxies: Vec<Network>,
    /// The time that a client gets to send a whole request (SEC-8).
    pub request_timeout: Duration,
    /// The time that open requests and background work get when the server stops.
    pub drain_timeout: Duration,
    /// This program. With `next_rs_image::COMMAND` it makes one image (SEC-7).
    pub program: PathBuf,
    /// The most that the caches of all apps can have on disk, in bytes. `None` is no limit, as in Next.js.
    pub cache_disk_limit: Option<u64>,
    /// The socket that tells the state of the apps.
    pub admin_socket: Option<PathBuf>,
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

/// After the drain timeout the connections close. The worker gets this long to notice and to
/// finish what does not depend on them.
const LAST_CALL: Duration = Duration::from_secs(1);

/// Sends the signal on, and gives the exit code when the server has to stop.
async fn next_signal(signals: &mut Signals, apps: &Apps) -> u8 {
    loop {
        let asked = signals.asked;
        let app = async {
            let (Some((signal, until)), Some(only)) = (asked, apps.only()) else {
                return std::future::pending().await;
            };
            match timeout_at(until, only.supervisor.after_signal()).await {
                Ok(AfterSignal::Exited(code)) => code,
                Ok(AfterSignal::Unhandled) | Err(_) => signal.exit_code(),
            }
        };
        let signal = tokio::select! {
            _ = signals.terminate.recv() => Signal::Terminate,
            _ = signals.interrupt.recv() => Signal::Interrupt,
            code = app => return code,
        };
        for site in apps.all() {
            site.supervisor.signal(signal.name());
        }
        // Without a worker there is no app that could do anything. And one app of many does not decide
        // when the server stops.
        let is_asked = signals.manual
            && apps
                .only()
                .is_some_and(|only| only.supervisor.current().is_some());
        if !is_asked {
            return signal.exit_code();
        }
        let until = Instant::now() + signals.drain_timeout;
        signals.asked.get_or_insert((signal, until));
    }
}

/// Which app answers on a listener.
#[derive(Clone)]
enum To {
    /// By the `host` header.
    Named(Arc<Apps>),
    /// This one, whatever the name.
    One(Arc<Site>),
}

impl To {
    async fn handle(&self, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
        match self {
            Self::One(site) => site.handle(request, peer).await,
            Self::Named(apps) => match apps.of(&request) {
                Ok(site) => site.handle(request, peer).await,
                Err(refusal) => refusal,
            },
        }
    }
}

/// What all listeners share.
#[derive(Clone)]
struct Connections {
    http: hyper::server::conn::http1::Builder,
    /// Asks the connections to end after their request. `None` at the address of one app of many, where only
    /// workers connect: they need it until they have ended.
    graceful: Option<Arc<GracefulShutdown>>,
    /// Closes the connections.
    abort: CancellationToken,
}

impl Connections {
    /// Accepts until the caller drops this.
    async fn accept(self, listener: TcpListener, to: To) -> Infallible {
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(e) => {
                    // Out of file descriptors, for example. Others can finish meanwhile.
                    log::error(format_args!("cannot accept a connection: {e}"));
                    sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            // Small parts of a stream must leave at once.
            let _ = stream.set_nodelay(true);
            let to = to.clone();
            let connection = self.http.serve_connection(
                TokioIo::new(stream),
                service_fn(move |request| {
                    let to = to.clone();
                    async move { Ok::<_, Infallible>(to.handle(request, peer).await) }
                }),
            );
            // An error means that the client went away, or sent something that is not HTTP. Neither is ours.
            let connection = match &self.graceful {
                Some(graceful) => Either::Left(graceful.watch(connection)),
                None => Either::Right(connection),
            };
            tokio::spawn(self.abort.clone().run_until_cancelled_owned(connection));
        }
    }
}

/// An address of its own for each app of many, only for this machine. Next.js sends requests to the
/// app itself (`__NEXT_PRIVATE_ORIGIN`), and so do apps, to `localhost` and `PORT`. At the address of
/// the server such a request does not name the app.
///
/// The second listener has the same port at `::1`, where some systems find `localhost` first. Without IPv6 the
/// first is enough.
async fn own_listeners() -> io::Result<(TcpListener, Option<TcpListener>)> {
    let mut tries = 0;
    loop {
        let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        match same_port(&first).await {
            Ok(second) => return Ok((first, second)),
            Err(_) if tries < 20 => tries += 1,
            Err(e) => return Err(e),
        }
    }
}

/// The listener at `::1` with the port of `first`. An error when another program has that port: the requests
/// of the app would go there.
async fn same_port(first: &TcpListener) -> io::Result<Option<TcpListener>> {
    let port = first.local_addr()?.port();
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await {
        Ok(second) => Ok(Some(second)),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => Err(e),
        Err(_) => Ok(None),
    }
}

/// Serves the apps until SIGTERM or SIGINT, then finishes the open requests. Gives the exit code.
///
/// With `NEXT_MANUAL_SIG_HANDLE` a signal goes to the only app and the server goes on, until the app
/// ends its process or the drain timeout is over.
///
/// # Errors
///
/// Returns an error when a build cannot be used or an address is taken.
pub async fn serve(apps: Vec<App>, options: Options) -> Result<u8, Box<dyn Error>> {
    let mut signals = Signals {
        terminate: signal(SignalKind::terminate())?,
        interrupt: signal(SignalKind::interrupt())?,
        manual: apps.iter().any(|app| app.worker.manual_signals),
        drain_timeout: options.drain_timeout,
        asked: None,
    };
    let listener = TcpListener::bind(options.address)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", options.address))?;
    let address = listener.local_addr()?;
    // Before the first worker starts.
    let admin = options
        .admin_socket
        .as_deref()
        .map(Socket::new)
        .transpose()?;

    let mut http = hyper::server::conn::http1::Builder::new();
    // The time to send the headers, also on an idle connection.
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_mins(1))
        // `maxHeadersCount` of Node.
        .max_headers(2000);
    let connections = Connections {
        http,
        graceful: Some(Arc::default()),
        abort: CancellationToken::new(),
    };
    // Dropping them closes the listeners.
    let (mut public, mut own_tasks) = (JoinSet::new(), JoinSet::new());
    let own_connections = Connections {
        graceful: None,
        abort: CancellationToken::new(),
        ..connections.clone()
    };
    let slots = images::shared_slots();
    let mut sites = vec![];
    for app in apps {
        let name = Arc::clone(&app.worker.name);
        let own = match app.hosts {
            Some(_) => Some(own_listeners().await?),
            None => None,
        };
        let own_port = match &own {
            Some((own, _)) => own.local_addr()?.port(),
            None => address.port(),
        };
        let site = Site::new(
            app,
            &options,
            address.port(),
            own_port,
            own.is_some().then(|| Arc::clone(&slots)),
        )
        .map_err(|e| match &*name {
            "" => e.to_string(),
            name => format!("the app {name}: {e}"),
        })?;
        let site = Arc::new(site);
        for listener in own
            .into_iter()
            .flat_map(|(v4, v6)| [Some(v4), v6])
            .flatten()
        {
            let to = To::One(Arc::clone(&site));
            own_tasks.spawn(own_connections.clone().accept(listener, to));
        }
        sites.push(site);
    }
    let apps = Arc::new(Apps::new(sites));
    // Before the first visitor, who could get an old page.
    apps.start().await;
    let _limit = apps.limit(options.cache_disk_limit);
    let to = match apps.only() {
        Some(only) => To::One(Arc::clone(only)),
        None => To::Named(Arc::clone(&apps)),
    };
    public.spawn(connections.clone().accept(listener, to));
    let admin = admin.map(|socket| socket.serve(Arc::clone(&apps)));
    log::info(format_args!("ready on http://{address}"));

    let code = next_signal(&mut signals, &apps).await;
    // Also waits until none of them has `connections`.
    public.shutdown().await;
    // One deadline for the requests and for the workers.
    let deadline = Instant::now() + options.drain_timeout;
    let Connections {
        graceful, abort, ..
    } = connections;
    let graceful = graceful.and_then(Arc::into_inner);
    let graceful = graceful.ok_or("a listener still runs")?;
    if timeout_at(deadline, graceful.shutdown()).await.is_err() {
        log::error(format_args!("some requests did not finish in time"));
        abort.cancel();
    }
    let deadline = deadline.max(Instant::now() + LAST_CALL);
    let own = apps.stop(deadline).await;
    // No worker is left that could ask.
    drop(own_tasks);
    own_connections.abort.cancel();
    drop(admin);
    Ok(own.unwrap_or(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn app_1_another_program_does_not_get_the_requests_of_an_app_to_itself() {
        for _ in 0..20 {
            let Ok(other) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await else {
                return; // No IPv6 here.
            };
            let port = other.local_addr().expect("address").port();
            // Somebody else can have this one.
            let Ok(first) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await else {
                continue;
            };
            same_port(&first).await.expect_err("taken");
            drop(other);
            // A program that another test starts just now has the port until it runs.
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                match same_port(&first).await {
                    Ok(second) => return assert!(second.is_some(), "IPv6"),
                    Err(error) => assert!(Instant::now() < end, "{error}"),
                }
                sleep(Duration::from_millis(10)).await;
            }
        }
        panic!("no free port");
    }
}
