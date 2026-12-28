//! The admin socket: the state of the apps for `next-rs status`, as HTTP over a Unix socket.

use std::convert::Infallible;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _,
    PermissionsExt as _,
};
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
use crate::explain::{self, Explained};
use crate::service::plain;

/// A socket that only the user of this server can open (SEC-5).
pub struct Socket {
    listener: UnixListener,
    file: File,
}

/// The file of the socket. Goes away with this, unless somebody has replaced it.
struct File {
    path: PathBuf,
    inode: u64,
    /// Held as long as this server uses the path. The system lets go of it when a server is killed. Its file
    /// stays: without it, two servers could each lock one of their own.
    _lock: fs::File,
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

/// The system has a limit of about 100 bytes.
fn check_length(path: &Path) -> io::Result<()> {
    let address = std::os::unix::net::SocketAddr::from_pathname(path);
    address
        .map(drop)
        .map_err(|e| io::Error::new(e.kind(), "the path is too long for a socket"))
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
        // The rename below works with any length, but then nobody could connect.
        check_length(path)?;
        let folder = path.parent().unwrap_or(Path::new("/"));
        DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(folder)?;
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(lock)?;
        if lock.try_lock().is_err() || UnixStream::connect(path).is_ok() {
            let why = "another server uses it. Stop that one first, or set another admin_socket";
            return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
        }
        if fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_socket()) {
            return Err(io::Error::other("something else has this name"));
        }
        // In a folder that is closed to others, so that nobody can connect before the file has its
        // permissions. The rename also replaces the socket of a server that was killed.
        let private = tempfile::Builder::new()
            .prefix(".n")
            .rand_bytes(4)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(folder)?;
        let new = private.path().join("s");
        check_length(&new)?;
        let listener = UnixListener::bind(&new)?;
        fs::set_permissions(&new, Permissions::from_mode(0o600))?;
        fs::rename(&new, path)?;
        let file = File {
            path: path.to_owned(),
            inode: fs::symlink_metadata(path)?.ino(),
            _lock: lock,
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
    match (request.method(), request.uri().path()) {
        (&Method::GET, "/status") => {}
        (&Method::POST, "/purge") => {
            let query = request.uri().query().unwrap_or_default();
            return match purge(query, &apps).await {
                Ok(()) => plain(StatusCode::OK, "OK"),
                Err((status, why)) => refusal(status, why),
            };
        }
        (&Method::GET, "/explain") => {
            let query = request.uri().query().unwrap_or_default();
            return match explain(query, &apps).await {
                Ok(explained) => as_json(&json!(explained)),
                Err((status, why)) => refusal(status, why),
            };
        }
        _ => return plain(StatusCode::NOT_FOUND, "Not Found"),
    }
    // It reads files of /proc.
    let Ok(status) = spawn_blocking(move || status(&apps)).await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    };
    as_json(&status)
}

fn refusal(status: StatusCode, why: String) -> Response<Body> {
    let mut response = Response::new(body::full(why));
    *response.status_mut() = status;
    response
}

fn as_json(value: &Value) -> Response<Body> {
    let mut response = Response::new(body::full(value.to_string()));
    let json = HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, json);
    response
}

/// `url`: a whole address, because its host says which app.
async fn explain(query: &str, apps: &Apps) -> Result<Explained, (StatusCode, String)> {
    let mut query = url::form_urlencoded::parse(query.as_bytes());
    let url = query.find(|(name, _)| name == "url");
    let url = url.map_or_default(|(_, url)| url);
    let address = explain::address(&url).ok_or_else(|| {
        let why = "expected a whole address, such as https://example.com/blog: name the host too";
        (StatusCode::BAD_REQUEST, why.to_owned())
    })?;
    let site = apps.at(&address.host);
    let site = site.ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            format!("no app has the host {}", address.host),
        )
    })?;
    let explained = site.explain(&address).await;
    explained.map_err(|why| (StatusCode::UNPROCESSABLE_ENTITY, why))
}

/// `app`, and `tag` or `path`.
async fn purge(query: &str, apps: &Apps) -> Result<(), (StatusCode, String)> {
    let query: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
    let value = |name| query.iter().find(|(own, _)| own == name).map(|(_, v)| &**v);
    let bad = |why: &str| (StatusCode::BAD_REQUEST, why.to_owned());
    let name = value("app").ok_or_else(|| bad("no app"))?;
    let site = apps.all().iter().find(|site| *site.name == *name);
    let site = site.ok_or_else(|| (StatusCode::NOT_FOUND, format!("there is no app `{name}`")))?;
    let result = match (value("tag"), value("path")) {
        (Some(tag), None) => site.purge_tag(tag).await,
        (None, Some(path)) => site.purge_path(path).await,
        _ => return Err(bad("expected a tag or a path")),
    };
    result.map_err(|why| (StatusCode::UNPROCESSABLE_ENTITY, why))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sec_5_only_a_socket_is_replaced() {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("admin.sock");
        for make in [
            |path: &Path| fs::write(path, "mine"),
            |path: &Path| fs::create_dir(path),
            |path: &Path| std::os::unix::fs::symlink("/dev/null", path),
        ] {
            make(&path).expect("made");
            let before = fs::symlink_metadata(&path).expect("there").ino();
            assert!(Socket::new(&path).is_err());
            assert_eq!(fs::symlink_metadata(&path).expect("there").ino(), before);
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
        }
        // Nobody could connect to it.
        let long = folder.path().join("x".repeat(100));
        let error = Socket::new(&long).err().expect("too long");
        assert!(error.to_string().contains("too long"), "{error}");
        // What a server that was killed leaves.
        drop(std::os::unix::net::UnixListener::bind(&path));
        let socket = Socket::new(&path).expect("replaced");
        assert!(Socket::new(&path).is_err());
        drop(socket);
        assert!(!path.exists());
        // A program that another test starts just now has our lock until it runs.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while let Err(error) = Socket::new(&path) {
            assert!(std::time::Instant::now() < end, "{error}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
