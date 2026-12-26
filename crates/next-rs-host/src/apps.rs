//! The apps of a server, and which one a request is for.

use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};

use http::{Request, Response, StatusCode, header};
use hyper::body::Incoming;
use next_rs_protocol::Manifest;
use next_rs_router::Router;
use next_rs_supervisor::{Supervisor, log};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::body::Body;
use crate::proxy::Proxy;
use crate::server::{App, Options};
use crate::service::{self, Revalidated, Service, Settings, closing, plain};

/// One app, with everything that is only its own.
pub struct Site {
    pub name: Arc<str>,
    pub hosts: Option<Vec<String>>,
    service: Arc<Service>,
    pub supervisor: Arc<Supervisor>,
    pub requests: AtomicU64,
}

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

impl Site {
    /// `port` is that of the server, and `own_port` the one where only this app answers.
    pub fn new(
        app: App,
        options: &Options,
        port: u16,
        own_port: u16,
        image_slots: Option<Arc<Semaphore>>,
    ) -> Result<Self, Box<dyn Error>> {
        let manifest = Manifest::load(&app.build)?;
        let router = Router::new(manifest.router_config())?;
        let mut worker = app.worker;
        let name = Arc::clone(&worker.name);
        worker.env.extend(own_address(&options.hostname, own_port));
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
        let settings = Settings {
            trusted: options.trusted_proxies.clone(),
            request_timeout: options.request_timeout,
            authority: authority(&options.hostname, own_port),
            port,
            build: app.build,
            program: options.program.clone(),
            image_slots,
        };
        let proxy = Proxy::new(Arc::clone(&supervisor));
        let service = Service::new(manifest, router, proxy, revalidated, settings);
        Ok(Self {
            name,
            hosts: app.hosts,
            service: Arc::new(service),
            supervisor,
            requests: AtomicU64::new(0),
        })
    }

    pub async fn handle(&self, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let answer = self.service.handle(request, peer);
        log::of(Arc::clone(&self.name), answer).await
    }
}

pub struct Apps {
    all: Vec<Arc<Site>>,
    by_host: HashMap<String, Arc<Site>>,
}

impl Apps {
    pub fn new(all: Vec<Arc<Site>>) -> Self {
        let names = |site: &Arc<Site>| {
            let hosts = site.hosts.iter().flatten().cloned();
            hosts
                .map(|host| (host, Arc::clone(site)))
                .collect::<Vec<_>>()
        };
        let by_host = all.iter().flat_map(names).collect();
        Self { all, by_host }
    }

    /// Starts the apps that are always on.
    pub fn wake(&self) {
        for site in &self.all {
            site.supervisor.wake();
        }
    }

    pub fn all(&self) -> &[Arc<Site>] {
        &self.all
    }

    /// The app that answers for every name.
    pub fn only(&self) -> Option<&Arc<Site>> {
        self.all.iter().find(|site| site.hosts.is_none())
    }

    /// The app that the request names, or what to answer when there is none.
    pub fn of<T>(&self, request: &Request<T>) -> Result<&Arc<Site>, Response<Body>> {
        let host = match request.headers().get(header::HOST) {
            Some(host) => host.to_str().unwrap_or_default(),
            // `requireHostHeader` of Node.
            None if request.version() == http::Version::HTTP_11 => {
                return Err(closing(StatusCode::BAD_REQUEST));
            }
            None => "",
        };
        let site = self.by_host.get(&name_of(host));
        site.ok_or_else(|| plain(StatusCode::NOT_FOUND, "Not Found"))
    }

    /// Stops all workers at the same time. Gives the exit code that the app of a server with only one
    /// chose.
    pub async fn stop(&self, deadline: Instant) -> Option<u8> {
        for site in &self.all {
            // With the last connection to the worker closed, it has nothing to wait for but its own work.
            site.service.stop();
        }
        let stopping = self.all.iter().map(|site| {
            let supervisor = Arc::clone(&site.supervisor);
            tokio::spawn(async move { supervisor.stop(deadline).await })
        });
        let mut code = None;
        for (stopping, site) in stopping.collect::<Vec<_>>().into_iter().zip(&self.all) {
            // An error is a panic, which has printed itself.
            let own = stopping.await.ok().flatten();
            if site.hosts.is_none() {
                code = own;
            }
        }
        code
    }
}

/// The name in a `host` header, as [`App::hosts`] has it: without the port and without the dot that
/// ends a complete name.
fn name_of(host: &str) -> String {
    let name = match host.rfind(':') {
        // Not a colon within the brackets of an IPv6 address.
        Some(colon) if !host[colon..].contains(']') => &host[..colon],
        _ => host,
    };
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_1_the_name_of_a_host_header() {
        for (host, name) in [
            ("Shop.Example.com", "shop.example.com"),
            ("shop.example.com:8080", "shop.example.com"),
            ("shop.example.com.:80", "shop.example.com"),
            ("[::1]:3000", "[::1]"),
            ("[::1]", "[::1]"),
            ("127.0.0.1", "127.0.0.1"),
            ("", ""),
            (":80", ""),
            ("shop.example.com..", "shop.example.com."),
        ] {
            assert_eq!(name_of(host), name, "{host}");
        }
    }
}
