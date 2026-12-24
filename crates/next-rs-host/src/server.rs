//! Listens, accepts and stops.

use std::convert::Infallible;
use std::error::Error;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use next_rs_protocol::Manifest;
use next_rs_router::Router;
use next_rs_supervisor::Supervisor;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{sleep, timeout};

use crate::forwarded::Network;
use crate::proxy::Proxy;
use crate::service::{Revalidated, Service};

/// How to serve one build.
pub struct Options {
    pub address: SocketAddr,
    /// The host name that the app sees in `request.url`. As in `next start`, it is never the Host
    /// header of the client.
    pub hostname: String,
    /// Proxies whose `x-forwarded-*` headers count.
    pub trusted_proxies: Vec<Network>,
    /// The time that open requests get when the server stops.
    pub drain_timeout: Duration,
    pub worker: next_rs_supervisor::Config,
}

/// Serves `build` until SIGTERM or SIGINT, then finishes the open requests.
///
/// # Errors
///
/// Returns an error when the build cannot be used or the address is taken.
pub async fn serve(build: &Path, options: Options) -> Result<(), Box<dyn Error>> {
    let manifest = Manifest::load(build)?;
    let router = Router::new(manifest.router_config())?;
    let revalidated = Revalidated::default();
    let supervisor = {
        let revalidated = Arc::clone(&revalidated);
        Arc::new(Supervisor::new(options.worker, move |tag| {
            revalidated
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(tag);
        })?)
    };
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let listener = TcpListener::bind(options.address)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", options.address))?;
    let address = listener.local_addr()?;
    let service = Arc::new(Service::new(
        manifest,
        router,
        Proxy::new(Arc::clone(&supervisor)),
        revalidated,
        options.trusted_proxies,
        &options.hostname,
        address.port(),
    ));
    println!("next-rs: ready on http://{address}");

    let mut http = hyper::server::conn::http1::Builder::new();
    // The time to send the headers, also on an idle connection.
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_mins(1));
    let graceful = GracefulShutdown::new();
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    // Out of file descriptors, for example. Others can finish meanwhile.
                    eprintln!("next-rs: cannot accept a connection: {e}");
                    sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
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
        tokio::spawn(async move {
            // The client went away, or sent something that is not HTTP. Neither is our error.
            let _ = connection.await;
        });
    }
    drop(listener);
    if timeout(options.drain_timeout, graceful.shutdown())
        .await
        .is_err()
    {
        eprintln!("next-rs: some requests did not finish in time");
    }
    supervisor.stop().await;
    Ok(())
}
