//! The apps of a server, and which one a request is for.

use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::SystemTime;

use http::{Request, Response, StatusCode, header};
use hyper::body::Incoming;
use next_rs_protocol::Manifest;
use next_rs_protocol::control::Tag;
use next_rs_router::Router;
use next_rs_supervisor::{Change, Origin, Supervisor, log};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tokio_util::task::AbortOnDropHandle;

use crate::body::Body;
use crate::explain::{Address, Explained};
use crate::limit::{self, Folders};
use crate::proxy::Proxy;
use crate::server::{App, Options};
use crate::service::{self, Revalidated, Service, Settings, closing, plain};
use crate::shared::{Shared, What, path_of};

/// One app, with everything that is only its own.
pub struct Site {
    pub name: Arc<str>,
    pub hosts: Option<Vec<String>>,
    service: Arc<Service>,
    pub supervisor: Arc<Supervisor>,
    pub requests: AtomicU64,
    /// `.next` in the build.
    dist: PathBuf,
    note: Arc<dyn Fn(&str) + Send + Sync>,
    /// The cache that the app has together with other servers.
    shared: Option<(Arc<Shared>, AbortOnDropHandle<()>)>,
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
        let dist = manifest.dist_dir.clone();
        let mut worker = app.worker;
        let name = Arc::clone(&worker.name);
        worker.env.extend(own_address(&options.hostname, own_port));
        let revalidated = Revalidated::default();
        // An app can revalidate any number of names. Only those of our pages mean something here.
        let known = service::tags(&manifest);
        let note: Arc<dyn Fn(&str) + Send + Sync> = {
            let revalidated = Arc::clone(&revalidated);
            Arc::new(move |tag: &str| {
                if known.contains(tag) {
                    revalidated
                        .write()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(tag.to_owned());
                }
            })
        };
        let pages = Arc::new(service::pages(&manifest));
        let shared = app
            .redis
            .map(|redis| Shared::new(redis, &name, &app.build).map(Arc::new))
            .transpose()?;
        worker.store = shared.as_ref().map(|shared| {
            let (shared, pages) = (Arc::clone(shared), Arc::clone(&pages));
            Box::new(move |listener| shared.serve(listener, &pages)) as next_rs_supervisor::Store
        });
        let supervisor = {
            let (note, shared) = (Arc::clone(&note), shared.clone());
            Arc::new(Supervisor::new(worker, move |change, origin| {
                note(&change.tag.tag);
                match (&shared, origin) {
                    (Some(shared), Origin::Worker) => shared.tell_tag(change),
                    (Some(shared), Origin::File) => shared.remember(change),
                    (None, _) => {}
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
        let service = Arc::new(service);
        let shared = shared.map(|shared| {
            let (service, supervisor) = (Arc::clone(&service), Arc::clone(&supervisor));
            let note = Arc::clone(&note);
            let heard = move |what: &What, at| match what {
                What::Tag(tag) => {
                    let change = Change {
                        at,
                        tag: tag.clone(),
                    };
                    supervisor.hear(&change);
                    note(&tag.tag);
                }
                What::Page(_) => {
                    let key = what.field();
                    let path = path_of(&key).map(service::readable);
                    if let Some(name) = path.and_then(|path| pages.get(&*path)) {
                        service.replaced(name);
                    }
                }
                // Only the workers have it.
                What::Data(_) => {}
            };
            let run = log::of(Arc::clone(&name), Arc::clone(&shared).run(heard));
            (shared, AbortOnDropHandle::new(tokio::spawn(run)))
        });
        Ok(Self {
            name,
            hosts: app.hosts,
            service,
            supervisor,
            dist,
            note,
            shared,
            requests: AtomicU64::new(0),
        })
    }

    /// Makes everything with a cache tag old, as `revalidateTag(tag, { expire: 0 })` in the app does.
    pub async fn purge_tag(&self, tag: &str) -> Result<(), String> {
        // First the handler of the app, which other servers may share.
        let safe = service::header_safe(tag);
        let answer = self.service.purge_in_app(&safe);
        log::of(Arc::clone(&self.name), answer).await?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let at = now.unwrap_or_default().as_secs_f64() * 1000.0;
        let tag = Tag {
            tag: safe,
            stale: None,
            expired: Some(at),
        };
        let change = Change { at, tag };
        let has_heard = self.supervisor.hear_now(&change).await;
        (self.note)(&change.tag.tag);
        if let Some((shared, _)) = &self.shared {
            shared.tell_tag(&change);
        }
        if !has_heard {
            return Err(
                "the app is too busy to answer. It hears of this when it goes on".to_owned(),
            );
        }
        Ok(())
    }

    /// Makes a page old, by the path that the app knows: `revalidatePath`, or `res.revalidate()` for a page of
    /// the Pages Router, which has no tag.
    pub async fn purge_path(&self, path: &str) -> Result<(), String> {
        let answer = self.service.purge(path);
        for tag in log::of(Arc::clone(&self.name), answer).await? {
            self.purge_tag(&tag).await?;
        }
        Ok(())
    }

    /// What the cache has for an address of the app (OBS-2).
    pub async fn explain(&self, address: &Address) -> Result<Explained, String> {
        let answer = self.service.explain(address);
        log::of(Arc::clone(&self.name), answer).await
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

    /// Waits for what other servers did with these apps, unless their Redis does not answer. Then starts the
    /// apps that are always on.
    pub async fn start(&self) {
        for (shared, _) in self.all.iter().filter_map(|site| site.shared.as_ref()) {
            shared.ready().await;
        }
        for site in &self.all {
            site.supervisor.wake();
        }
    }

    /// Keeps the caches of all apps below a limit on disk, until the task is dropped.
    pub fn limit(&self, bytes: Option<u64>) -> Option<AbortOnDropHandle<()>> {
        let folders = self.all.iter().map(|site| Folders {
            supervisor: Arc::clone(&site.supervisor),
            dist: site.dist.clone(),
            made: site.service.manifest.cache_files(),
        });
        let watch = limit::watch(folders.collect(), bytes?);
        Some(AbortOnDropHandle::new(tokio::spawn(watch)))
    }

    pub fn all(&self) -> &[Arc<Site>] {
        &self.all
    }

    /// The app that answers for every name.
    pub fn only(&self) -> Option<&Arc<Site>> {
        self.all.iter().find(|site| site.hosts.is_none())
    }

    /// The app with this host, which can have a port.
    pub fn at(&self, host: &str) -> Option<&Arc<Site>> {
        self.by_host.get(&name_of(host)).or_else(|| self.only())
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
        // What the apps revalidated last is for the other servers too.
        for (shared, _) in self.all.iter().filter_map(|site| site.shared.as_ref()) {
            shared.finish().await;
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
