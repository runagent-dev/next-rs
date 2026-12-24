//! Starts, watches and stops the worker of one app (docs/prd.md, "App lifecycle").
//!
//! The worker starts when the first request needs it, so an app that serves only files has none.
//! However many requests wait, one worker starts. After a crash the next request starts it again,
//! with a growing delay when crashes repeat.

use std::ffi::OsString;
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use next_rs_protocol::control::{self, FromWorker, MAX_MESSAGE, PROTOCOL_VERSION, ToWorker};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);
/// A worker that ran this long was healthy: its crash starts a new series.
const HEALTHY: Duration = Duration::from_secs(10);

/// What V8 prints before it aborts on a full heap.
const HEAP_FULL: &str = "JavaScript heap out of memory";

/// The largest JavaScript heap of a worker, in MiB.
#[derive(Debug, Clone, Copy)]
pub struct Heap {
    pub start: u32,
    /// RUN-4: a worker that ran out of heap starts again with twice as much, up to this.
    pub cap: u32,
}

/// How to run the worker.
pub struct Config {
    /// The JavaScript runtime, for example `node`.
    pub runtime: PathBuf,
    /// Flags for the runtime, before the script.
    pub flags: Vec<OsString>,
    /// `None` leaves the limit to the runtime.
    pub heap: Option<Heap>,
    pub script: PathBuf,
    pub build: PathBuf,
    /// The whole environment of the worker. Nothing else of ours reaches it (SEC-1).
    pub env: Vec<(OsString, OsString)>,
    pub start_timeout: Duration,
    pub drain_timeout: Duration,
}

/// A worker that accepts requests.
#[derive(Debug, PartialEq, Eq)]
pub struct Worker {
    /// Increases with each start.
    pub generation: u64,
    pub pid: u32,
    pub socket: PathBuf,
}

/// Why no worker is available. For the log and the operator, never for the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable(pub String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unavailable {}

#[derive(Clone)]
enum State {
    /// Asleep, starting or waiting to start again.
    Down,
    Ready(Arc<Worker>),
    Closed,
}

#[derive(Clone)]
struct Status {
    state: State,
    /// How many starts failed, and why the last one did.
    failures: (u64, String),
}

type OnTag = Box<dyn Fn(String) + Send + Sync>;

struct Shared {
    config: Config,
    on_tag: OnTag,
    /// Holds the sockets. Only this user can enter it (SEC-5).
    dir: TempDir,
    demand: Notify,
    status: watch::Sender<Status>,
}

pub struct Supervisor {
    shared: Arc<Shared>,
    stop: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Supervisor {
    /// Makes the supervisor. No worker starts yet. `on_tag` hears of each cache tag that the app
    /// revalidates.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder for the sockets cannot be made.
    pub fn new(
        config: Config,
        on_tag: impl Fn(String) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("next-rs-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let (status, _) = watch::channel(Status {
            state: State::Down,
            failures: (0, String::new()),
        });
        let shared = Arc::new(Shared {
            config,
            on_tag: Box::new(on_tag),
            dir,
            demand: Notify::new(),
            status,
        });
        let stop = CancellationToken::new();
        let task = tokio::spawn(run(Arc::clone(&shared), stop.clone()));
        Ok(Self {
            shared,
            stop,
            task: Mutex::new(Some(task)),
        })
    }

    /// The worker, started first when there is none.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker does not start, or after [`Self::stop`].
    pub async fn worker(&self) -> Result<Arc<Worker>, Unavailable> {
        let mut status = self.shared.status.subscribe();
        let failures = status.borrow().failures.0;
        loop {
            {
                let now = status.borrow_and_update();
                match &now.state {
                    State::Ready(worker) => return Ok(Arc::clone(worker)),
                    State::Closed => return Err(Unavailable("the server is stopping".into())),
                    State::Down if now.failures.0 > failures => {
                        return Err(Unavailable(now.failures.1.clone()));
                    }
                    State::Down => self.shared.demand.notify_one(),
                }
            }
            if status.changed().await.is_err() {
                return Err(Unavailable("the supervisor ended".into()));
            }
        }
    }

    /// The worker if one is ready. Starts nothing.
    #[must_use]
    pub fn current(&self) -> Option<Arc<Worker>> {
        match &self.shared.status.borrow().state {
            State::Ready(worker) => Some(Arc::clone(worker)),
            _ => None,
        }
    }

    /// Lets the worker finish its requests, then stops it. Kills it after the drain timeout.
    pub async fn stop(&self) {
        self.stop.cancel();
        if let Some(task) = self.task.lock().await.take() {
            // An error is a panic in the task, which has printed itself.
            let _ = task.await;
        }
    }
}

/// A started worker process.
struct Running {
    worker: Arc<Worker>,
    child: Child,
    control: OwnedWriteHalf,
    messages: JoinHandle<()>,
    heap_full: Arc<AtomicBool>,
    stderr: Option<JoinHandle<()>>,
}

/// Why a start failed.
struct Failure {
    message: String,
    heap_full: bool,
}

async fn run(shared: Arc<Shared>, stop: CancellationToken) {
    let mut heap = shared.config.heap;
    let mut delay = Duration::ZERO;
    let mut not_before = Instant::now();
    for generation in 1.. {
        let started = tokio::select! {
            () = stop.cancelled() => break,
            started = async {
                shared.demand.notified().await;
                sleep_until(not_before).await;
                start(&shared, generation, heap).await
            } => started,
        };
        let began = Instant::now();
        let heap_full = match started {
            Ok(mut running) => {
                set(&shared, State::Ready(Arc::clone(&running.worker)));
                let exit = tokio::select! {
                    exit = running.child.wait() => exit,
                    () = stop.cancelled() => {
                        set(&shared, State::Closed);
                        drain(running, shared.config.drain_timeout).await;
                        break;
                    }
                };
                set(&shared, State::Down);
                // Before the next start: a message of the old worker must not arrive late.
                let _ = running.messages.await;
                if let Some(stderr) = running.stderr {
                    // Bounded, because a child of the worker may keep the pipe open.
                    let _ = timeout(Duration::from_secs(1), stderr).await;
                }
                eprintln!("next-rs: the worker stopped: {}", describe(exit));
                running.heap_full.load(Ordering::Relaxed)
            }
            Err(failure) => {
                eprintln!("next-rs: {}", failure.message);
                shared.status.send_modify(|status| {
                    status.failures = (status.failures.0 + 1, failure.message);
                });
                failure.heap_full
            }
        };
        delay = if began.elapsed() >= HEALTHY {
            FIRST_DELAY
        } else {
            (delay * 2).clamp(FIRST_DELAY, MAX_DELAY)
        };
        not_before = Instant::now() + delay;
        if heap_full && let Some(heap) = &mut heap {
            grow(heap);
        }
    }
    set(&shared, State::Closed);
}

fn set(shared: &Shared, state: State) {
    shared.status.send_modify(|status| status.state = state);
}

fn grow(heap: &mut Heap) {
    let next = heap.start.saturating_mul(2).min(heap.cap);
    if next == heap.start {
        eprintln!(
            "next-rs: the app needs more than its largest heap of {next} MiB. Raise it with --max-heap"
        );
    } else {
        eprintln!(
            "next-rs: the app ran out of heap at {} MiB; the next worker gets {next} MiB",
            heap.start
        );
    }
    heap.start = next;
}

fn describe(exit: io::Result<ExitStatus>) -> String {
    match exit {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => format!("exit code {code}"),
            (None, Some(signal)) => format!("signal {signal}"),
            (None, None) => "unknown status".to_owned(),
        },
        Err(e) => format!("its status is unknown: {e}"),
    }
}

async fn start(
    shared: &Arc<Shared>,
    generation: u64,
    heap: Option<Heap>,
) -> Result<Running, Failure> {
    let config = &shared.config;
    let plain = |message: String| Failure {
        message,
        heap_full: false,
    };
    let socket = |name: &str| shared.dir.path().join(format!("{name}-{generation}.sock"));
    let (http, control) = (socket("http"), socket("control"));
    let listener = UnixListener::bind(&control)
        .map_err(|e| plain(format!("cannot make the socket {}: {e}", control.display())))?;

    let mut command = Command::new(&config.runtime);
    command.args(&config.flags);
    if let Some(heap) = heap {
        command.arg(format!("--max-old-space-size={}", heap.start));
    }
    command
        .arg(&config.script)
        .args([&config.build, &http, &control])
        .env_clear()
        .envs(config.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        // Its own group: Ctrl-C reaches only us, and we drain the worker.
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| {
        let runtime = config.runtime.display();
        plain(format!(
            "cannot start the runtime {runtime}: {e}. Is it installed?"
        ))
    })?;
    let heap_full = Arc::new(AtomicBool::new(false));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(forward(pipe, Arc::clone(&heap_full))));

    let handshake = async {
        let (stream, _) = listener.accept().await?;
        let (mut reader, writer) = stream.into_split();
        match receive(&mut reader).await? {
            Some(FromWorker::Ready { protocol, pid }) if protocol == PROTOCOL_VERSION => {
                Ok((reader, writer, pid))
            }
            other => Err(io::Error::other(format!(
                "expected `ready` with protocol {PROTOCOL_VERSION}, got {other:?}"
            ))),
        }
    };
    let result = tokio::select! {
        result = timeout(config.start_timeout, handshake) => match result {
            Ok(Ok(ready)) => Ok(ready),
            Ok(Err(e)) => Err(format!("the worker did not start: {e}")),
            Err(_) => Err(format!("the worker was not ready after {:?}", config.start_timeout)),
        },
        exit = child.wait() => Err(format!("the worker stopped before it was ready: {}", describe(exit))),
    };
    match result {
        Ok((reader, control, pid)) => Ok(Running {
            worker: Arc::new(Worker {
                generation,
                pid,
                socket: http,
            }),
            child,
            control,
            messages: listen(shared, reader),
            heap_full,
            stderr,
        }),
        Err(message) => {
            let _ = child.kill().await;
            if let Some(stderr) = stderr {
                let _ = timeout(Duration::from_secs(1), stderr).await;
            }
            Err(Failure {
                message,
                heap_full: heap_full.load(Ordering::Relaxed),
            })
        }
    }
}

/// Passes the worker's errors on to our stderr, and notes when its heap is full.
async fn forward(pipe: tokio::process::ChildStderr, heap_full: Arc<AtomicBool>) {
    let mut lines = BufReader::new(pipe);
    let mut out = tokio::io::stderr();
    let mut line = Vec::new();
    while let Ok(1..) = lines.read_until(b'\n', &mut line).await {
        if String::from_utf8_lossy(&line).contains(HEAP_FULL) {
            heap_full.store(true, Ordering::Relaxed);
        }
        let _ = out.write_all(&line).await;
        line.clear();
    }
}

/// Handles the messages of a ready worker until it closes the socket.
fn listen(shared: &Arc<Shared>, mut reader: OwnedReadHalf) -> JoinHandle<()> {
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        loop {
            match receive(&mut reader).await {
                Ok(Some(FromWorker::RevalidateTag { tag })) => (shared.on_tag)(tag),
                Ok(Some(FromWorker::Ready { .. })) => {}
                Ok(None) => return,
                Err(e) => return eprintln!("next-rs: the worker's control socket: {e}"),
            }
        }
    })
}

/// The next message, or `None` when the worker closed the socket.
async fn receive(reader: &mut OwnedReadHalf) -> io::Result<Option<FromWorker>> {
    let length = match reader.read_u32().await {
        Ok(length) => length,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return Ok(None),
        Err(e) => return Err(e),
    };
    if length > MAX_MESSAGE {
        return Err(io::Error::other(format!("a message of {length} bytes")));
    }
    let mut body = vec![0; length as usize];
    reader.read_exact(&mut body).await?;
    Ok(Some(control::decode(&body)?))
}

async fn drain(mut running: Running, limit: Duration) {
    if let Ok(message) = control::encode(&ToWorker::Drain) {
        // An error means that the worker is gone already.
        let _ = running.control.write_all(&message).await;
    }
    if timeout(limit, running.child.wait()).await.is_err() {
        eprintln!("next-rs: the worker did not finish within {limit:?}; stopping it now");
        let _ = running.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_4_the_heap_doubles_up_to_the_cap() {
        let mut heap = Heap {
            start: 128,
            cap: 400,
        };
        let mut seen = vec![];
        for _ in 0..3 {
            grow(&mut heap);
            seen.push(heap.start);
        }
        assert_eq!(seen, [256, 400, 400]);
    }
}
