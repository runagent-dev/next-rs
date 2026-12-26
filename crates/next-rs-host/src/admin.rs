//! The admin socket: the state of the apps for `next-rs status`, as HTTP over a Unix socket.

use std::convert::Infallible;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use http::{HeaderValue, Method, Response, StatusCode, header};
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use next_rs_supervisor::{log, usage};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::sleep;

use crate::apps::{Apps, Site};
use crate::body::{self, Body};
use crate::service::plain;

/// A socket that only the user of this server can open (SEC-5).
pub struct Socket {
    listener: UnixListener,
    file: File,
}

/// The file of the socket. Goes away with this, unless another server has replaced it.
struct File {
    path: PathBuf,
    inode: u64,
}

impl Drop for File {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|meta| meta.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The socket while it answers.
pub struct Serving {
    task: JoinHandle<Infallible>,
    _file: File,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Socket {
    pub fn new(path: &Path) -> io::Result<Self> {
        Self::make(path).map_err(|e| {
            let path = path.display();
            io::Error::new(
                e.kind(),
                format!("cannot make the admin socket {path}: {e}"),
            )
        })
    }

    fn make(path: &Path) -> io::Result<Self> {
        let folder = path.parent().unwrap_or(Path::new("/"));
        DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(folder)?;
        if UnixStream::connect(path).is_ok() {
            let why = "another server answers there. Stop it first, or set another admin_socket";
            return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
        }
        if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file()) {
            return Err(io::Error::other("a file with this name exists"));
        }
        // In a folder that is closed to others, so that nobody can connect before the file has its
        // permissions. The rename also replaces the socket of a server that was killed.
        let private = tempfile::Builder::new()
            .prefix(".n")
            .rand_bytes(4)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(folder)?;
        let new = private.path().join("s");
        let listener = UnixListener::bind(&new)?;
        fs::set_permissions(&new, Permissions::from_mode(0o600))?;
        fs::rename(&new, path)?;
        let file = File {
            path: path.to_owned(),
            inode: fs::symlink_metadata(path)?.ino(),
        };
        Ok(Self { listener, file })
    }

    pub fn serve(self, apps: Arc<Apps>) -> Serving {
        let Self { listener, file } = self;
        let task = tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        log::error(format_args!("the admin socket cannot accept: {e}"));
                        sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let apps = Arc::clone(&apps);
                let service = service_fn(move |request| {
                    let apps = Arc::clone(&apps);
                    async move { Ok::<_, Infallible>(answer(&request, apps).await) }
                });
                let connection = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .serve_connection(TokioIo::new(stream), service);
                tokio::spawn(async move {
                    // The client went away, for example.
                    let _ = connection.await;
                });
            }
        });
        Serving { task, _file: file }
    }
}

async fn answer<T>(request: &http::Request<T>, apps: Arc<Apps>) -> Response<Body> {
    if (request.method(), request.uri().path()) != (&Method::GET, "/status") {
        return plain(StatusCode::NOT_FOUND, "Not Found");
    }
    // It reads files of /proc.
    let Ok(status) = spawn_blocking(move || status(&apps)).await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    };
    let mut response = Response::new(body::full(status.to_string()));
    let json = HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, json);
    response
}

fn status(apps: &Apps) -> Value {
    let pid = std::process::id();
    let apps: Vec<Value> = apps.all().iter().map(|site| app(site)).collect();
    json!({ "pid": pid, "memoryBytes": usage::own_memory(), "apps": apps })
}

fn app(site: &Site) -> Value {
    let report = site.supervisor.report();
    json!({
        "name": &*site.name,
        "state": report.state,
        "reason": report.reason,
        "hosts": site.hosts,
        "pid": report.pid,
        "memoryBytes": report.memory,
        "cpuSeconds": report.processor_time.as_secs_f64(),
        "requests": site.requests.load(Ordering::Relaxed),
        "workerRequests": report.requests,
        "activeRequests": report.active,
        "wakes": report.wakes,
        "crashes": report.crashes,
        "lastWakeMs": report.last_wake.map(|time| time.as_secs_f64() * 1000.0),
    })
}
