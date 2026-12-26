//! Starts, watches and stops the worker of one app (docs/prd.md, "App lifecycle").
//!
//! The worker starts when the first request needs it, so an app that serves only files has none.
//! However many requests wait, one worker starts. After a crash the next request starts it again,
//! with a growing delay when crashes repeat.

#![warn(clippy::print_stderr, clippy::print_stdout)]

pub mod log;
mod sockets;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use next_rs_protocol::control::{
    self, DRAINED, FromWorker, MAX_MESSAGE, PROTOCOL_VERSION, Tag, ToWorker,
};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::sockets::Sockets;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);
/// A worker that ran this long was healthy: its crash starts a new series.
const HEALTHY: Duration = Duration::from_secs(10);

/// The size of the tags in one message, far below [`MAX_MESSAGE`].
const TAGS_PER_MESSAGE: usize = 512 * 1024;

/// How long a request can be on its way to a worker after the server knows that it is lost.
const LAST_REQUESTS: Duration = Duration::from_secs(1);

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
    /// `NEXT_MANUAL_SIG_HANDLE`: after a signal the app itself ends the worker.
    pub manual_signals: bool,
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

/// A cache tag that a worker revalidated.
struct Revalidated {
    /// Increases with each message.
    number: u64,
    generation: u64,
    tag: Tag,
}

#[derive(Default)]
struct Tags {
    /// The number of the last one.
    last: u64,
    by_name: BTreeMap<String, Revalidated>,
}

type OnTag = Box<dyn Fn(&str) + Send + Sync>;

struct Shared {
    config: Config,
    on_tag: OnTag,
    /// What the workers revalidated, for the next one.
    tags: std::sync::Mutex<Tags>,
    /// The number of the last tag from a worker that was already replaced. Its successor runs.
    late_tag: watch::Sender<u64>,
    /// The generation that started last.
    latest: AtomicU64,
    demand: Notify,
    /// The generation of a worker that lost its socket.
    lost: watch::Sender<u64>,
    /// The signal that asks the server to stop.
    signal: watch::Sender<Option<&'static str>>,
    after_signal: watch::Sender<Option<AfterSignal>>,
    /// When a worker that drains is killed.
    deadline: watch::Sender<Option<Instant>>,
    status: watch::Sender<Status>,
}

impl Shared {
    fn new(config: Config, on_tag: OnTag) -> Self {
        Self {
            config,
            on_tag,
            tags: std::sync::Mutex::default(),
            late_tag: watch::channel(0).0,
            latest: AtomicU64::new(0),
            demand: Notify::new(),
            lost: watch::channel(0).0,
            signal: watch::channel(None).0,
            after_signal: watch::channel(None).0,
            deadline: watch::channel(None).0,
            status: watch::channel(Status {
                state: State::Down,
                failures: (0, String::new()),
            })
            .0,
        }
    }
}

/// What came of a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSignal {
    /// The app ended its worker with this code.
    Exited(u8),
    /// The app has no handler for the signal.
    Unhandled,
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
    /// Returns an error when the folder for the sockets of a worker cannot be made.
    pub fn new(config: Config, on_tag: impl Fn(&str) + Send + Sync + 'static) -> io::Result<Self> {
        let parents = sockets::parents();
        // Now, not on the first request that needs a worker.
        drop(Sockets::new(&parents)?);
        for parent in &parents {
            sockets::remove_abandoned(parent);
        }
        let shared = Arc::new(Shared::new(config, Box::new(on_tag)));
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

    /// Replaces a worker whose socket is gone: something emptied the folder for temporary files.
    pub fn lost(&self, generation: u64) {
        self.shared.lost.send_replace(generation);
    }

    /// Tells the worker that the server got a signal and will stop, so that the app can react at
    /// once, as it does under `next start`.
    pub fn signal(&self, name: &'static str) {
        self.shared.signal.send_replace(Some(name));
    }

    /// Waits for what the app does with a signal. Only with `manual_signals`, and only when a worker
    /// runs.
    pub async fn after_signal(&self) -> AfterSignal {
        let mut after = self.shared.after_signal.subscribe();
        let said = after.wait_for(Option::is_some).await;
        // An error means that no worker is left.
        said.ok().and_then(|s| *s).unwrap_or(AfterSignal::Unhandled)
    }

    /// Lets the worker finish its requests and background work, then stops it. Kills it at
    /// `deadline`. Returns the exit code when the app ended the worker after a signal, as its own
    /// handler can: under `next start` that ends the server.
    pub async fn stop(&self, deadline: Instant) -> Option<u8> {
        self.shared.deadline.send_replace(Some(deadline));
        self.stop.cancel();
        if let Some(task) = self.task.lock().await.take() {
            // An error is a panic in the task, which has printed itself.
            let _ = task.await;
        }
        match *self.shared.after_signal.borrow() {
            Some(AfterSignal::Exited(code)) => Some(code),
            _ => None,
        }
    }
}

/// A started worker process.
struct Running {
    worker: Arc<Worker>,
    _sockets: Sockets,
    child: Child,
    /// Messages to the worker. A task writes them, so that a worker that does not read holds nothing
    /// else up.
    control: mpsc::UnboundedSender<ToWorker>,
    /// The signal that it heard of.
    signal: Option<&'static str>,
    /// The number of the last tag that it heard of.
    tags: u64,
    messages: JoinHandle<()>,
    heap_full: Arc<AtomicBool>,
    stderr: Option<JoinHandle<()>>,
}

/// Why a start failed.
struct Failure {
    message: String,
    heap_full: bool,
    /// A signal ended it that asks to stop. When it is for the whole cgroup, it reaches the worker
    /// before its script can catch it, and requests may still wait for an answer.
    stopped: bool,
}

/// Says that there will be no worker any more, also when the task panics: requests must not wait.
struct Closed(Arc<Shared>);

impl Drop for Closed {
    fn drop(&mut self) {
        set(&self.0, State::Closed);
    }
}

/// How the time of a ready worker ends.
enum End {
    Exit(io::Result<ExitStatus>),
    /// Its socket is gone.
    Lost,
    Stop,
}

async fn watch_over(running: &mut Running, shared: &Shared, stop: &CancellationToken) -> End {
    let mut signal = shared.signal.subscribe();
    let mut late_tag = shared.late_tag.subscribe();
    let mut lost = shared.lost.subscribe();
    let generation = running.worker.generation;
    loop {
        signal.mark_unchanged();
        pass_signal(running, shared);
        if *late_tag.borrow_and_update() > running.tags {
            // An error means that the worker is gone; its exit comes next.
            let tags = tags_after(shared, running.tags, generation);
            running.tags = tags.0;
            for message in tag_messages(tags.1) {
                let _ = running.control.send(message);
            }
        }
        tokio::select! {
            biased;
            exit = running.child.wait() => return End::Exit(exit),
            // Before `stop`, which comes right after it.
            Ok(()) = signal.changed() => {}
            () = stop.cancelled() => return End::Stop,
            Ok(_) = lost.wait_for(|lost| *lost == generation) => return End::Lost,
            Ok(()) = late_tag.changed() => {}
        }
    }
}

/// Tells the worker of the signal that the server got, once.
fn pass_signal(running: &mut Running, shared: &Shared) {
    let name = *shared.signal.borrow();
    if name != running.signal
        && let Some(name) = name
    {
        running.signal = Some(name);
        let signal = name.to_owned();
        // An error means that the worker is gone; its exit comes next.
        let _ = running.control.send(ToWorker::Signal { signal });
    }
}

/// The tags that others than `generation` revalidated after the one with this number, and the
/// number of the last tag.
fn tags_after(shared: &Shared, number: u64, generation: u64) -> (u64, Vec<Tag>) {
    let tags = shared.tags.lock().unwrap_or_else(PoisonError::into_inner);
    let new = tags
        .by_name
        .values()
        .filter(|t| t.number > number && t.generation != generation);
    (tags.last, new.map(|t| t.tag.clone()).collect())
}

/// The tags in messages of a limited size.
fn tag_messages(tags: Vec<Tag>) -> Vec<ToWorker> {
    let mut messages = vec![];
    let mut part = vec![];
    let mut size = 0;
    for tag in tags {
        // As JSON, which can be longer than the text.
        let length = match control::encode(&tag) {
            Ok(json) => json.len(),
            Err(e) => {
                log::error(format_args!("a cache tag stays with its worker: {e}"));
                continue;
            }
        };
        if size + length > TAGS_PER_MESSAGE && !part.is_empty() {
            let tags = std::mem::take(&mut part);
            messages.push(ToWorker::Tags { tags });
            size = 0;
        }
        size += length;
        part.push(tag);
    }
    if !part.is_empty() {
        messages.push(ToWorker::Tags { tags: part });
    }
    messages
}

/// Writes messages to the worker until nobody has more or the worker is gone.
fn write_all(mut writer: OwnedWriteHalf) -> mpsc::UnboundedSender<ToWorker> {
    let (control, mut messages) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(message) = messages.recv().await {
            if send(&mut writer, &message).await.is_err() {
                return;
            }
        }
    });
    control
}

/// The exit code when the app ended the worker itself: neither a signal nor our `drain` did.
fn ended_by_app(exit: &io::Result<ExitStatus>) -> Option<u8> {
    let code = exit.as_ref().ok()?.code().filter(|code| *code != DRAINED)?;
    Some(u8::try_from(code).unwrap_or(1))
}

async fn run(shared: Arc<Shared>, stop: CancellationToken) {
    let _closed = Closed(Arc::clone(&shared));
    let mut heap = shared.config.heap;
    let mut delay = Duration::ZERO;
    let mut not_before = Instant::now();
    // The workers that lost their socket and finish what they have.
    let mut replaced = JoinSet::new();
    let mut was_stopped = false;
    for generation in 1.. {
        let started = tokio::select! {
            () = stop.cancelled() => break,
            started = async {
                shared.demand.notified().await;
                sleep_until(not_before).await;
                start(&shared, generation, heap).await
            } => started,
        };
        while replaced.try_join_next().is_some() {}
        let began = Instant::now();
        let heap_full = match started {
            Ok(mut running) => {
                was_stopped = false;
                set(&shared, State::Ready(Arc::clone(&running.worker)));
                // Several requests may have asked for this one worker. What is left of that must
                // not start another one after a crash.
                tokio::select! {
                    biased;
                    () = shared.demand.notified() => {}
                    () = std::future::ready(()) => {}
                }
                let exit = match watch_over(&mut running, &shared, &stop).await {
                    End::Exit(exit) => exit,
                    End::Lost => {
                        log::error(format_args!("the worker lost its socket; starting another"));
                        set(&shared, State::Down);
                        // It finishes the requests that it has. Some can still be on their way to it,
                        // and a worker that drains closes the connections where it sees none.
                        let (shared, stop) = (Arc::clone(&shared), stop.clone());
                        replaced.spawn(async move {
                            let _ = timeout(LAST_REQUESTS, stop.cancelled()).await;
                            drain(running, &shared).await;
                        });
                        continue;
                    }
                    End::Stop => {
                        set(&shared, State::Closed);
                        drain(running, &shared).await;
                        break;
                    }
                };
                if shared.config.manual_signals && running.signal.is_some() {
                    set(&shared, State::Closed);
                    let code = exit.ok().map_or(1, exit_code);
                    let after = AfterSignal::Exited(code);
                    shared.after_signal.send_replace(Some(after));
                    break;
                }
                if running.signal.is_some()
                    && let Some(code) = ended_by_app(&exit)
                {
                    set(&shared, State::Closed);
                    let after = AfterSignal::Exited(code);
                    shared.after_signal.send_replace(Some(after));
                    break;
                }
                set(&shared, State::Down);
                // Before the next start: a message of the old worker must not arrive late.
                let _ = running.messages.await;
                if let Some(stderr) = running.stderr {
                    // Bounded, because a child of the worker may keep the pipe open.
                    let _ = timeout(Duration::from_secs(1), stderr).await;
                }
                log::error(format_args!("the worker stopped: {}", describe(exit)));
                running.heap_full.load(Ordering::Relaxed)
            }
            Err(failure) if failure.stopped && !was_stopped => {
                // The next one gets no such signal, unless somebody sends another.
                was_stopped = true;
                shared.demand.notify_one();
                continue;
            }
            Err(failure) => {
                log::error(format_args!("{}", failure.message));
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
    while replaced.join_next().await.is_some() {}
}

/// As a shell reports it: 128 and the signal.
fn exit_code(status: ExitStatus) -> u8 {
    let code = status.code().or(status.signal().map(|s| 128 + s));
    code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1)
}

fn set(shared: &Shared, state: State) {
    shared.status.send_modify(|status| status.state = state);
}

fn grow(heap: &mut Heap) {
    let next = heap.start.saturating_mul(2).min(heap.cap);
    if next == heap.start {
        log::error(format_args!(
            "the app needs more than its largest heap of {next} MiB. Raise it with --max-heap"
        ));
    } else {
        log::error(format_args!(
            "the app ran out of heap at {} MiB; the next worker gets {next} MiB",
            heap.start
        ));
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
        stopped: false,
    };
    shared.latest.store(generation, Ordering::Relaxed);
    // A new folder each time: whoever removed the old one could have made another in its place.
    let sockets = Sockets::new(&sockets::parents())
        .map_err(|e| plain(format!("cannot make a folder for the sockets: {e}")))?;
    let (http, control) = (sockets.http(), sockets.control());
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
        let (mut reader, mut writer) = stream.into_split();
        let pid = match receive(&mut reader).await? {
            Some(FromWorker::Hello { protocol, pid }) if protocol == PROTOCOL_VERSION => pid,
            other => {
                return Err(io::Error::other(format!(
                    "expected `hello` with protocol {PROTOCOL_VERSION}, got {other:?}"
                )));
            }
        };
        let (last_tag, tags) = tags_after(shared, 0, generation);
        for message in tag_messages(tags) {
            send(&mut writer, &message).await?;
        }
        send(&mut writer, &ToWorker::Start).await?;
        match receive(&mut reader).await? {
            Some(FromWorker::Ready) => Ok((reader, writer, pid, last_tag)),
            other => Err(io::Error::other(format!("expected `ready`, got {other:?}"))),
        }
    };
    let mut stopped = false;
    let result = tokio::select! {
        result = timeout(config.start_timeout, handshake) => match result {
            Ok(Ok(ready)) => Ok(ready),
            Ok(Err(e)) => Err(format!("the worker did not start: {e}")),
            Err(_) => Err(format!("the worker was not ready after {:?}", config.start_timeout)),
        },
        exit = child.wait() => {
            // SIGINT and SIGTERM.
            stopped = exit.as_ref().is_ok_and(|e| matches!(e.signal(), Some(2 | 15)));
            Err(format!("the worker stopped before it was ready: {}", describe(exit)))
        }
    };
    match result {
        Ok((reader, control, pid, tags)) => Ok(Running {
            worker: Arc::new(Worker {
                generation,
                pid,
                socket: http,
            }),
            _sockets: sockets,
            child,
            control: write_all(control),
            signal: None,
            tags,
            messages: listen(shared, reader, generation),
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
                stopped,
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
fn listen(shared: &Arc<Shared>, mut reader: OwnedReadHalf, generation: u64) -> JoinHandle<()> {
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        loop {
            match receive(&mut reader).await {
                Ok(Some(FromWorker::RevalidateTag(tag))) => {
                    (shared.on_tag)(&tag.tag);
                    revalidated(&shared, tag, generation);
                }
                Ok(Some(FromWorker::SignalUnhandled)) => {
                    let after = Some(AfterSignal::Unhandled);
                    shared.after_signal.send_replace(after);
                }
                Ok(Some(FromWorker::Hello { .. } | FromWorker::Ready)) => {}
                Ok(None) => return,
                // The message arrived whole, so the next one is readable.
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    log::error(format_args!("a message of the worker is not valid: {e}"));
                }
                Err(e) => {
                    return log::error(format_args!("the worker's control socket: {e}"));
                }
            }
        }
    })
}

/// Keeps the tag for the next worker. When a replaced worker sent it, the current one hears of it too.
/// The other way round there is no message: a replaced worker only finishes the requests that it has.
/// The last message wins, as in the one map of `next start`. The times in it do not tell the order:
/// `expired` can be in the future.
fn revalidated(shared: &Shared, tag: Tag, generation: u64) {
    let mut tags = shared.tags.lock().unwrap_or_else(PoisonError::into_inner);
    tags.last += 1;
    let number = tags.last;
    tags.by_name.insert(
        tag.tag.clone(),
        Revalidated {
            number,
            generation,
            tag,
        },
    );
    if generation < shared.latest.load(Ordering::Relaxed) {
        shared.late_tag.send_replace(number);
    }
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

async fn send(writer: &mut OwnedWriteHalf, message: &ToWorker) -> io::Result<()> {
    writer.write_all(&control::encode(message)?).await
}

async fn drain(mut running: Running, shared: &Shared) {
    let mut signal = shared.signal.subscribe();
    pass_signal(&mut running, shared);
    // An error means that the worker is gone already.
    let _ = running.control.send(ToWorker::Drain);
    let mut deadline = shared.deadline.subscribe();
    let late = async {
        let at = deadline.wait_for(Option::is_some).await.map(|at| *at);
        // An error: the supervisor is gone, and nobody waits for the worker any more.
        if let Ok(Some(at)) = at {
            sleep_until(at).await;
        }
    };
    tokio::pin!(late);
    loop {
        tokio::select! {
            exit = running.child.wait() => {
                if running.signal.is_some()
                    && let Some(code) = ended_by_app(&exit)
                {
                    let after = AfterSignal::Exited(code);
                    shared.after_signal.send_replace(Some(after));
                }
                return;
            }
            () = &mut late => {
                log::error(format_args!("the worker did not finish in time; stopping it now"));
                let _ = running.child.kill().await;
                return;
            }
            Ok(()) = signal.changed() => pass_signal(&mut running, shared),
        }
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

    fn tag(expired: f64) -> Tag {
        Tag {
            tag: "posts".to_owned(),
            stale: None,
            expired: Some(expired),
        }
    }

    #[test]
    fn cac_1_the_last_revalidation_wins_whichever_worker_made_it() {
        let config = Config {
            runtime: PathBuf::new(),
            flags: vec![],
            heap: None,
            script: PathBuf::new(),
            build: PathBuf::new(),
            env: vec![],
            start_timeout: Duration::ZERO,
            manual_signals: false,
        };
        let shared = Shared::new(config, Box::new(|_| {}));
        shared.latest.store(2, Ordering::Relaxed);
        // The first one of the new worker ends in a year, the one of the old worker at once.
        revalidated(&shared, tag(1000.0 + 31_536_000_000.0), 2);
        revalidated(&shared, tag(6000.0), 1);
        assert_eq!(*shared.late_tag.borrow(), 2);
        assert_eq!(tags_after(&shared, 1, 2), (2, vec![tag(6000.0)]));
    }
}
