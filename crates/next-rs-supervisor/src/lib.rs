//! Starts, watches and stops the worker of one app (docs/prd.md, "App lifecycle").
//!
//! The worker starts when the first request needs it, so an app that serves only files has none.
//! However many requests wait, one worker starts. After a crash the next request starts it again,
//! with a growing delay when crashes repeat. An app that nobody uses can sleep: its worker ends.

#![warn(clippy::print_stderr, clippy::print_stdout)]

mod activity;
pub mod log;
mod sockets;
mod tags;
pub mod usage;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use next_rs_protocol::control::{
    self, DRAINED, FromWorker, MAX_MESSAGE, OLDEST_VERSION, PROTOCOL_VERSION, Tag, ToWorker,
};
use rustix::process::{
    Pid, Signal, WaitOptions, kill_process_group, test_kill_process_group, waitpgid,
};
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use tokio::net::UnixListener;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use crate::activity::Activity;
use crate::log::{Own, Sink};
use crate::sockets::Sockets;
pub use crate::tags::Change;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);
/// A worker that ran this long was healthy: its crash starts a new series.
const HEALTHY: Duration = Duration::from_secs(10);

/// With a longer pause than this after a crash, requests get an error instead of waiting for it.
const PATIENCE: Duration = Duration::from_secs(1);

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

/// How long an app keeps its worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sleep {
    /// From the first request that needs it until the server stops.
    Never,
    /// Until nobody used it for this long. The worker then gets `drain` to end.
    After { idle: Duration, drain: Duration },
    /// All the time, also without a request (APP-6). A worker that another one replaces gets `drain`
    /// to end.
    AlwaysOn { drain: Duration },
}

impl Sleep {
    /// How long a worker can take to end while the server goes on. `None` is no limit.
    fn drain(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::After { drain, .. } | Self::AlwaysOn { drain } => Some(drain),
        }
    }
}

/// How to run the worker.
pub struct Config {
    /// The name of the app in the log. Empty when the server has only one.
    pub name: Arc<str>,
    pub sleep: Sleep,
    /// How many requests can wait for a worker. `None` is no limit.
    pub queue_limit: Option<usize>,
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
    /// Whether the next run of the server knows what the app revalidated. `next start` forgets it.
    pub keep_revalidations: bool,
    /// Answers each worker about a cache that it shares with other servers, at a socket of its own.
    pub store: Option<Store>,
    /// The most bytes of pages and values that a worker keeps in memory, if the app does not say less.
    pub memory_cache: Option<u64>,
}

/// Starts to answer at the socket of one worker, until the task is dropped.
pub type Store = Box<dyn Fn(UnixListener) -> JoinHandle<()> + Send + Sync>;

impl Config {
    /// Whether the server has other apps too. Then the app gets nothing from the place where the server runs.
    fn is_one_of_many(&self) -> bool {
        !self.name.is_empty()
    }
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
    /// No worker, and nobody needs one. Also between a crash and the next request.
    Asleep,
    /// A request waits for the worker.
    Starting,
    /// It crashed again and again. Until the pause is over, requests get an error.
    Failed,
    Ready(Arc<Worker>),
    Closed,
}

/// A request that needs the worker, until its whole answer is sent. Meanwhile the app does not sleep.
pub struct Busy(Arc<Shared>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.activity.end();
    }
}

/// A place in the queue of those who wait for a worker.
struct Place<'a>(&'a AtomicUsize);

impl<'a> Place<'a> {
    fn take(waiting: &'a AtomicUsize, limit: Option<usize>) -> Option<Self> {
        let place = Self(waiting);
        // With `place` gone, the number is right again.
        let before = waiting.fetch_add(1, Ordering::Relaxed);
        limit.is_none_or(|limit| before < limit).then_some(place)
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The processes of an app and their processor time.
#[derive(Default)]
struct Processes {
    /// Each with the time that we saw last.
    alive: BTreeMap<u32, Duration>,
    ended: Duration,
}

/// How often we note the processor time of a worker: after a crash nobody can ask for it any more.
const LOOK: Duration = Duration::from_secs(2);

/// One process, as long as it runs.
struct Alive {
    shared: Arc<Shared>,
    pid: u32,
    looks: JoinHandle<()>,
}

impl Alive {
    fn new(shared: &Arc<Shared>, pid: u32) -> Self {
        shared.processes().alive.insert(pid, Duration::ZERO);
        let looks = tokio::spawn({
            let shared = Arc::clone(shared);
            async move {
                loop {
                    tokio::time::sleep(LOOK).await;
                    shared.look(pid);
                }
            }
        });
        Self {
            shared: Arc::clone(shared),
            pid,
            looks,
        }
    }

    /// Notes the processor time while the process is still there.
    fn look(&self) {
        self.shared.look(self.pid);
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.looks.abort();
        let mut processes = self.shared.processes();
        let last = processes.alive.remove(&self.pid);
        processes.ended += last.unwrap_or_default();
    }
}

/// What an app does and uses (OBS-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// `asleep`, `starting`, `ready`, `draining` or `failed` (docs/prd.md, "App lifecycle").
    pub state: &'static str,
    /// Why it failed.
    pub reason: Option<String>,
    pub pid: Option<u32>,
    /// Bytes, of all its workers.
    pub memory: u64,
    /// Of all its workers so far. What a worker used in the last `LOOK` before its end may not be in it.
    pub processor_time: Duration,
    /// The requests for the worker now, and all so far.
    pub active: u64,
    pub requests: u64,
    /// How many workers got ready, and how long the last one took.
    pub wakes: u64,
    pub last_wake: Option<Duration>,
    /// How many workers stopped without being asked, or did not start.
    pub crashes: u64,
}

#[derive(Clone)]
struct Status {
    state: State,
    /// How many starts failed, and why the last one did.
    failures: (u64, String),
    wakes: u64,
    last_wake: Option<Duration>,
    crashes: u64,
}

/// A cache tag that a worker revalidated.
struct Revalidated {
    /// Increases with each message.
    number: u64,
    generation: u64,
    change: Change,
}

#[derive(Default)]
struct Tags {
    /// The number of the last one.
    last: u64,
    by_name: BTreeMap<String, Revalidated>,
    /// For the next run of the server. `None` when that is not possible.
    file: Option<tags::File>,
}

type OnTag = Box<dyn Fn(&Change, Origin) + Send + Sync>;

/// Where a revalidated tag comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The app revalidated it just now.
    Worker,
    /// An earlier run of the server.
    File,
}

struct Shared {
    config: Config,
    on_tag: OnTag,
    /// What the workers revalidated, for the next one.
    tags: std::sync::Mutex<Tags>,
    /// The number of the last tag from a worker that was already replaced. Its successor runs.
    late_tag: watch::Sender<u64>,
    /// The number of the last tag that the current worker has for sure.
    heard: watch::Sender<u64>,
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
    activity: Activity,
    waiting: AtomicUsize,
    processes: std::sync::Mutex<Processes>,
    /// The workers that fell asleep and finish what they have.
    draining: AtomicUsize,
}

impl Shared {
    fn look(&self, pid: u32) {
        let now = usage::processor_time(pid);
        if let Some(last) = self.processes().alive.get_mut(&pid) {
            // A process that just ended has no time any more.
            *last = now.max(*last);
        }
    }

    fn processes(&self) -> std::sync::MutexGuard<'_, Processes> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn new(config: Config, on_tag: OnTag) -> Self {
        Self {
            config,
            on_tag,
            tags: std::sync::Mutex::default(),
            late_tag: watch::channel(0).0,
            heard: watch::channel(0).0,
            latest: AtomicU64::new(0),
            demand: Notify::new(),
            lost: watch::channel(0).0,
            signal: watch::channel(None).0,
            after_signal: watch::channel(None).0,
            deadline: watch::channel(None).0,
            status: watch::channel(Status {
                state: State::Asleep,
                failures: (0, String::new()),
                wakes: 0,
                last_wake: None,
                crashes: 0,
            })
            .0,
            activity: Activity::new(),
            waiting: AtomicUsize::new(0),
            processes: std::sync::Mutex::default(),
            draining: AtomicUsize::new(0),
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
    pub fn new(
        config: Config,
        on_tag: impl Fn(&Change, Origin) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let parents = sockets::parents();
        // Now, not on the first request that needs a worker.
        drop(Sockets::new(&parents)?);
        for parent in &parents {
            sockets::remove_abandoned(parent);
        }
        let shared = Arc::new(Shared::new(config, Box::new(on_tag)));
        if shared.config.keep_revalidations {
            earlier_tags(&shared);
        }
        let stop = CancellationToken::new();
        let name = Arc::clone(&shared.config.name);
        let task = tokio::spawn(log::of(name, run(Arc::clone(&shared), stop.clone())));
        Ok(Self {
            shared,
            stop,
            task: Mutex::new(Some(task)),
        })
    }

    /// Starts the worker of an app that is always on. Not before all apps can be served: when one cannot, the
    /// server ends at once, and what the worker started would go on.
    pub fn wake(&self) {
        if matches!(self.shared.config.sleep, Sleep::AlwaysOn { .. }) {
            self.shared.demand.notify_one();
        }
    }

    /// Tells the workers, now and later, of a tag that the app revalidated on another server.
    pub fn hear(&self, change: &Change) {
        revalidated(&self.shared, change, 0);
    }

    /// The same, and waits until the worker that runs now has it. `false` when that one is stuck: it hears of the tag
    /// when it goes on.
    pub async fn hear_now(&self, change: &Change) -> bool {
        let number = revalidated(&self.shared, change, 0);
        let mut heard = self.shared.heard.subscribe();
        let mut status = self.shared.status.subscribe();
        // The next worker gets it before its first request.
        let is_gone = |status: &Status| !matches!(status.state, State::Starting | State::Ready(_));
        let done = async {
            tokio::select! {
                _ = heard.wait_for(|heard| *heard >= number) => {}
                _ = status.wait_for(is_gone) => {}
            }
        };
        timeout(Duration::from_secs(10), done).await.is_ok()
    }

    /// Says that a request needs the worker, until the result is dropped.
    #[must_use]
    pub fn busy(&self) -> Busy {
        self.shared.activity.begin();
        Busy(Arc::clone(&self.shared))
    }

    /// The worker, started first when there is none. It stays as long as `_busy`.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker does not start, when it crashed too often, when too many
    /// requests wait for it, or after [`Self::stop`].
    pub async fn worker(&self, _busy: &Busy) -> Result<Arc<Worker>, Unavailable> {
        let mut place = None;
        let mut status = self.shared.status.subscribe();
        let failures = status.borrow().failures.0;
        loop {
            {
                let now = status.borrow_and_update();
                match &now.state {
                    State::Ready(worker) => return Ok(Arc::clone(worker)),
                    State::Closed => return Err(Unavailable("the server is stopping".into())),
                    State::Failed => return Err(Unavailable(now.failures.1.clone())),
                    State::Asleep | State::Starting if now.failures.0 > failures => {
                        return Err(Unavailable(now.failures.1.clone()));
                    }
                    State::Asleep => self.shared.demand.notify_one(),
                    State::Starting => {}
                }
            }
            if place.is_none() {
                let limit = self.shared.config.queue_limit;
                place = Place::take(&self.shared.waiting, limit);
                if place.is_none() {
                    return Err(Unavailable("too many requests wait for the worker".into()));
                }
            }
            if status.changed().await.is_err() {
                return Err(Unavailable("the supervisor ended".into()));
            }
        }
    }

    /// How many workers started so far.
    #[must_use]
    pub fn starts(&self) -> u64 {
        self.shared.latest.load(Ordering::Relaxed)
    }

    /// Whether a worker runs or starts.
    #[must_use]
    pub fn is_awake(&self) -> bool {
        let state = &self.shared.status.borrow().state;
        matches!(state, State::Starting | State::Ready(_))
    }

    /// The worker if one is ready. Starts nothing.
    #[must_use]
    pub fn current(&self) -> Option<Arc<Worker>> {
        match &self.shared.status.borrow().state {
            State::Ready(worker) => Some(Arc::clone(worker)),
            _ => None,
        }
    }

    /// What the app does and uses now. Reads files of `/proc`, which can take some milliseconds.
    #[must_use]
    pub fn report(&self) -> Report {
        // First of all: an app that sleeps now has no memory any more, but not the other way round.
        let status = self.shared.status.borrow().clone();
        let is_draining = self.shared.draining.load(Ordering::Relaxed) > 0;
        let pids: Vec<u32> = self.shared.processes().alive.keys().copied().collect();
        let memory = pids.iter().map(|pid| usage::memory(*pid)).sum();
        let times: Vec<Duration> = pids.iter().map(|p| usage::processor_time(*p)).collect();
        let processor_time = {
            let mut processes = self.shared.processes();
            for (pid, time) in pids.iter().zip(times) {
                if let Some(last) = processes.alive.get_mut(pid) {
                    // A process that just ended has no time any more.
                    *last = time.max(*last);
                }
            }
            processes.ended + processes.alive.values().sum::<Duration>()
        };
        let (active, requests) = self.shared.activity.requests();
        Report {
            state: match status.state {
                State::Asleep if !is_draining => "asleep",
                State::Asleep | State::Closed => "draining",
                State::Starting => "starting",
                State::Failed => "failed",
                State::Ready(_) => "ready",
            },
            reason: matches!(status.state, State::Failed).then_some(status.failures.1),
            pid: match &status.state {
                State::Ready(worker) => Some(worker.pid),
                _ => None,
            },
            memory,
            processor_time,
            active,
            requests,
            wakes: status.wakes,
            last_wake: status.last_wake,
            crashes: status.crashes,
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
    /// The process group: the worker and what it started.
    group: Option<Pid>,
    alive: Option<Alive>,
    _sockets: Sockets,
    _store: Option<AbortOnDropHandle<()>>,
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
    output: Output,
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
    /// Nobody uses it, and no request can get it any more.
    Idle,
    Stop,
}

/// Lets the app sleep, unless somebody needs the worker again. A request says that it is there before
/// it looks at the state, and the state cannot change during this look at the requests. So either we
/// see the request here, or it sees that there is no worker.
fn fall_asleep(shared: &Shared, idle: Duration) -> bool {
    shared.status.send_if_modified(|status| {
        let is_idle = shared.activity.is_idle(idle);
        if is_idle {
            shared.draining.fetch_add(1, Ordering::Relaxed);
            status.state = State::Asleep;
        }
        is_idle
    })
}

async fn watch_over(running: &mut Running, shared: &Shared, stop: &CancellationToken) -> End {
    let mut signal = shared.signal.subscribe();
    let mut late_tag = shared.late_tag.subscribe();
    let mut lost = shared.lost.subscribe();
    let generation = running.worker.generation;
    let idle = async |shared: &Shared| match shared.config.sleep {
        Sleep::After { idle, .. } => {
            shared.activity.idle(idle).await;
            idle
        }
        Sleep::Never | Sleep::AlwaysOn { .. } => std::future::pending().await,
    };
    loop {
        signal.mark_unchanged();
        pass_signal(running, shared);
        if *late_tag.borrow_and_update() > running.tags {
            // An error means that the worker is gone; its exit comes next.
            let tags = tags_after(shared, running.tags, generation);
            running.tags = tags.0;
            let end = ToWorker::Tags {
                tags: vec![],
                number: Some(tags.0),
            };
            for message in tag_messages(tags.1).into_iter().chain([end]) {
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
            time = idle(shared) => if fall_asleep(shared, time) {
                return End::Idle;
            },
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
    (tags.last, new.map(|t| t.change.tag.clone()).collect())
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
            messages.push(ToWorker::Tags { tags, number: None });
            size = 0;
        }
        size += length;
        part.push(tag);
    }
    if !part.is_empty() {
        messages.push(ToWorker::Tags {
            tags: part,
            number: None,
        });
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

/// The exit code when a signal to the server ended the worker, through the app's own handler.
fn ended_by_signal(
    running: &Running,
    shared: &Shared,
    exit: &io::Result<ExitStatus>,
) -> Option<u8> {
    running.signal?;
    if shared.config.manual_signals {
        return Some(exit.as_ref().map_or(1, |status| exit_code(*status)));
    }
    ended_by_app(exit)
}

/// Lets a worker without a socket finish the requests that it has. Some can still be on their way to
/// it, and a worker that drains closes the connections where it sees none.
async fn replace(running: Running, shared: Arc<Shared>, stop: CancellationToken) {
    let _ = timeout(LAST_REQUESTS, stop.cancelled()).await;
    let most = shared.config.sleep.drain();
    finish(running, &shared, most).await;
}

/// How long the programs that a worker started get to end.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// How long the reader of our output gets for the last lines of a worker.
const SLOW_READER: Duration = Duration::from_secs(5);

/// Ends the worker after its work, or after `most`.
async fn finish(mut running: Running, shared: &Shared, most: Option<Duration>) {
    drain(&mut running, shared, most).await;
    clean_up(running, shared).await;
}

/// Does what is left after the end of a worker.
async fn clean_up(running: Running, shared: &Shared) {
    // What it revalidated last is for the next run of the server too.
    let _ = timeout(LAST_WORDS, running.messages).await;
    end_group(shared.config.sleep, running.group).await;
    let most = if shared.config.is_one_of_many() {
        SLOW_READER
    } else {
        LAST_WORDS
    };
    last_lines(shared, running.output, LAST_WORDS, most).await;
}

/// The tasks that pass the output of a worker on.
#[derive(Default)]
struct Output {
    tasks: Vec<JoinHandle<()>>,
    /// How many of them write now, to a reader that can be slow.
    writing: Arc<AtomicUsize>,
    /// The worker is gone. From now on they do not wait for ever for that reader: each has a pipe open.
    ended: CancellationToken,
}

/// Waits until the output of a process that ended is passed on.
async fn last_lines(shared: &Shared, output: Output, most_quiet: Duration, most: Duration) {
    let Output {
        tasks,
        writing,
        ended,
    } = output;
    ended.cancel();
    let begin = Instant::now();
    let mut quiet = begin;
    while tasks.iter().any(|task| !task.is_finished()) {
        let now = Instant::now();
        if writing.load(Ordering::Relaxed) > 0 {
            quiet = now;
        }
        // A program that the worker started may keep a pipe open and write nothing. And nobody may read our
        // own output any more.
        if now - quiet >= most_quiet || now - begin >= most {
            return;
        }
        // The server cannot wait any longer either.
        let deadline = *shared.deadline.borrow();
        if deadline.is_some_and(|at| now >= at + LAST_WORDS) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Notes the end of the processes of `group` that are our children. Those that lost their parent are, when
/// the server is the first process of a container. Until then they still count as a part of the group.
fn reap(group: Pid) {
    while let Ok(Some(_)) = waitpgid(group, WaitOptions::NOHANG) {}
}

/// Ends what a worker started and left behind. An app that sleeps and wakes would collect such programs.
/// Under `next start` they go on, so with `Sleep::Never` they do here too.
async fn end_group(sleep: Sleep, group: Option<Pid>) {
    let Some(group) = group.filter(|_| sleep != Sleep::Never) else {
        return;
    };
    // The number stays taken as long as one process of the group is there.
    if kill_process_group(group, Signal::TERM).is_err() {
        return;
    }
    let end = Instant::now() + LAST_WORDS;
    let mut is_killed = false;
    loop {
        reap(group);
        // After the kill, only one that hangs in the system can still be there.
        if test_kill_process_group(group).is_err() || Instant::now() >= end + LAST_WORDS / 2 {
            return;
        }
        if Instant::now() >= end && !is_killed {
            is_killed = true;
            let _ = kill_process_group(group, Signal::KILL);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Kills the processes of a start that nobody waits for any more: the server stops meanwhile.
struct Unfinished(Option<Pid>);

impl Unfinished {
    fn new(config: &Config, group: Option<Pid>) -> Self {
        Self(group.filter(|_| config.sleep != Sleep::Never))
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

/// Ends the worker of an app that fell asleep.
async fn retire(mut running: Running, shared: Arc<Shared>) {
    // As before a stop: apps send their last telemetry in such a handler.
    let name = "SIGTERM";
    running.signal = Some(name);
    let signal = name.to_owned();
    // An error means that the worker is gone; its exit comes next.
    let _ = running.control.send(ToWorker::Signal { signal });
    let most = shared.config.sleep.drain();
    finish(running, &shared, most).await;
    shared.draining.fetch_sub(1, Ordering::Relaxed);
}

/// Notes the end of a worker that nobody asked to end. Gives whether its heap was full, and what the log
/// says.
async fn crashed(
    shared: &Shared,
    running: Running,
    exit: io::Result<ExitStatus>,
) -> (bool, String) {
    shared.status.send_modify(|status| {
        status.state = State::Asleep;
        status.crashes += 1;
    });
    // Before the next start: a message of the old worker must not arrive late.
    let _ = running.messages.await;
    // What it wrote is in the pipe already. The next start does not wait long for a program that keeps it open.
    last_lines(shared, running.output, LAST_WORDS / 5, LAST_WORDS).await;
    let why = format!("the worker stopped: {}", describe(exit));
    log::error(format_args!("{why}"));
    (running.heap_full.load(Ordering::Relaxed), why)
}

/// The time after repeated crashes when requests get an error. `false` when the server stops.
async fn pause(shared: &Shared, stop: &CancellationToken, until: Instant, why: String) -> bool {
    shared.status.send_modify(|status| {
        status.state = State::Failed;
        status.failures.1 = why;
    });
    tokio::select! {
        () = stop.cancelled() => return false,
        () = sleep_until(until) => {}
    }
    // Of the requests that got an error. The next one asks again.
    forget_demand(shared).await;
    set(shared, State::Asleep);
    true
}

async fn forget_demand(shared: &Shared) {
    tokio::select! {
        biased;
        () = shared.demand.notified() => {}
        () = std::future::ready(()) => {}
    }
}

/// Gives the worker, which took `time` to start, to those who wait for it.
fn ready(shared: &Shared, running: &Running, time: Duration) {
    shared.status.send_modify(|status| {
        status.state = State::Ready(Arc::clone(&running.worker));
        status.wakes += 1;
        status.last_wake = Some(time);
    });
}

async fn run(shared: Arc<Shared>, stop: CancellationToken) {
    let _closed = Closed(Arc::clone(&shared));
    let mut heap = shared.config.heap;
    let mut delay = Duration::ZERO;
    let mut not_before = Instant::now();
    // The workers that lost their socket and finish what they have.
    let mut replaced = JoinSet::new();
    let mut was_stopped = false;
    let mut demanded = Instant::now();
    for generation in 1.. {
        let started = tokio::select! {
            () = stop.cancelled() => break,
            started = async {
                // The first one waits for `wake`.
                if generation == 1 || !matches!(shared.config.sleep, Sleep::AlwaysOn { .. }) {
                    shared.demand.notified().await;
                }
                set(&shared, State::Starting);
                // Several requests may have asked for this one worker. What is left of that must not start
                // another one. From here on nobody asks, and all wait for this one.
                forget_demand(&shared).await;
                sleep_until(not_before).await;
                demanded = Instant::now();
                start(&shared, generation, heap).await
            } => started,
        };
        while replaced.try_join_next().is_some() {}
        let began = Instant::now();
        let (heap_full, why) = match started {
            Ok(mut running) => {
                was_stopped = false;
                ready(&shared, &running, demanded.elapsed());
                let exit = match watch_over(&mut running, &shared, &stop).await {
                    End::Exit(exit) => exit,
                    End::Lost => {
                        log::error(format_args!("the worker lost its socket; starting another"));
                        set(&shared, State::Asleep);
                        replaced.spawn(log::of(log::app(), {
                            replace(running, Arc::clone(&shared), stop.clone())
                        }));
                        continue;
                    }
                    End::Idle => {
                        // It served well, so the next one starts without a pause.
                        delay = Duration::ZERO;
                        let retired = retire(running, Arc::clone(&shared));
                        replaced.spawn(log::of(log::app(), retired));
                        continue;
                    }
                    End::Stop => {
                        set(&shared, State::Closed);
                        finish(running, &shared, None).await;
                        break;
                    }
                };
                if let Some(code) = ended_by_signal(&running, &shared, &exit) {
                    set(&shared, State::Closed);
                    let after = AfterSignal::Exited(code);
                    shared.after_signal.send_replace(Some(after));
                    clean_up(running, &shared).await;
                    break;
                }
                // At the same time, because what the worker started can keep its output open.
                replaced.spawn(end_group(shared.config.sleep, running.group));
                crashed(&shared, running, exit).await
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
                    status.state = State::Asleep;
                    status.failures = (status.failures.0 + 1, failure.message.clone());
                    status.crashes += 1;
                });
                (failure.heap_full, failure.message)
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
        // Under `next start` there is no such state, so with `Sleep::Never` requests wait.
        let is_patient = delay <= PATIENCE || shared.config.sleep == Sleep::Never;
        if !is_patient && !pause(&shared, &stop, not_before, why).await {
            break;
        }
    }
    // Such a worker can ask its own app for something. It must not wait for one that never starts.
    set(&shared, State::Closed);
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
            "the app needs more than its largest heap of {next} MiB. Raise it with --max-heap, or max_heap in next-rs.toml"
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

/// A path to the runtime does not depend on the folder where the process starts. A name alone is a
/// program in `$PATH`.
fn program(runtime: &Path) -> PathBuf {
    if runtime.components().count() > 1 {
        std::path::absolute(runtime).unwrap_or_else(|_| runtime.to_owned())
    } else {
        runtime.to_owned()
    }
}

/// The process of a worker.
fn command(config: &Config, heap: Option<Heap>, http: &Path, control: &Path) -> Command {
    let mut command = Command::new(program(&config.runtime));
    command.args(&config.flags);
    if let Some(heap) = heap {
        command.arg(format!("--max-old-space-size={}", heap.start));
    }
    command
        .arg(&config.script)
        .args([&config.build, http, control])
        .env_clear()
        .envs(config.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        // With several apps, each line needs the name of its app.
        .stdout(if config.is_one_of_many() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .stderr(Stdio::piped())
        // Its own group: Ctrl-C reaches only us, and we drain the worker.
        .process_group(0)
        .kill_on_drop(true);
    if config.is_one_of_many() {
        command
            .arg("one-of-many")
            // Bun reads `.env` where it starts, and the folder of the server can have one with its secrets
            // (SEC-1). This folder has none; the worker reads those of the app itself.
            .current_dir(&config.build);
    }
    if let Some(bytes) = config.memory_cache {
        command.arg(format!("memory-cache={bytes}"));
    }
    command
}

/// Waits until the worker accepts requests. Gives the connection to it, its process, and the number of the
/// last tag that it heard of.
async fn shake_hands(
    shared: &Shared,
    listener: &UnixListener,
    generation: u64,
) -> io::Result<(OwnedReadHalf, OwnedWriteHalf, u32, u64)> {
    let (stream, _) = listener.accept().await?;
    let (mut reader, mut writer) = stream.into_split();
    let pid = match receive(&mut reader).await? {
        Some(FromWorker::Hello { protocol, pid })
            if (OLDEST_VERSION..=PROTOCOL_VERSION).contains(&protocol) =>
        {
            pid
        }
        other => {
            return Err(io::Error::other(format!(
                "expected `hello` with protocol {PROTOCOL_VERSION}, got {other:?}. Build the app again"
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

    let store_path = config.store.as_ref().map(|_| sockets.store());
    let store = store_path.as_ref().zip(config.store.as_ref());
    let store = store.map(|(path, store)| {
        let listener = UnixListener::bind(path);
        listener.map(|listener| AbortOnDropHandle::new(store(listener)))
    });
    let store = store
        .transpose()
        .map_err(|e| plain(format!("cannot make the socket of the cache: {e}")))?;

    let mut command = command(config, heap, &http, &control);
    if let Some(path) = &store_path {
        let mut flag = OsString::from("store=");
        flag.push(path);
        command.arg(flag);
    }
    let mut child = command.spawn().map_err(|e| {
        let runtime = config.runtime.display();
        plain(format!(
            "cannot start the runtime {runtime}: {e}. Is it installed?"
        ))
    })?;
    let alive = child.id().map(|pid| Alive::new(shared, pid));
    let group = child
        .id()
        .and_then(|pid| Pid::from_raw(pid.try_into().ok()?));
    let mut unfinished = Unfinished::new(config, group);
    let heap_full = Arc::new(AtomicBool::new(false));
    let label = log::label(&config.name);
    let mut output = Output::default();
    if let Some(pipe) = child.stdout.take() {
        let task = forward(pipe, Own::Output, label.clone(), Arc::default(), &output);
        output.tasks.push(tokio::spawn(task));
    }
    if let Some(pipe) = child.stderr.take() {
        let task = forward(pipe, Own::Error, label, Arc::clone(&heap_full), &output);
        output.tasks.push(tokio::spawn(task));
    }

    let handshake = shake_hands(shared, &listener, generation);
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
        Ok((reader, control, pid, tags)) => {
            shared.activity.started(generation);
            has_heard(shared, tags);
            unfinished.0 = None;
            Ok(Running {
                worker: Arc::new(Worker {
                    generation,
                    pid,
                    socket: http,
                }),
                group,
                alive,
                _sockets: sockets,
                _store: store,
                child,
                control: write_all(control),
                signal: None,
                tags,
                messages: listen(shared, reader, generation),
                heap_full,
                output,
            })
        }
        Err(message) => {
            let _ = child.kill().await;
            end_group(shared.config.sleep, group).await;
            unfinished.0 = None;
            last_lines(shared, output, LAST_WORDS, LAST_WORDS).await;
            Err(Failure {
                message,
                heap_full: heap_full.load(Ordering::Relaxed),
                stopped,
            })
        }
    }
}

/// A longer line goes on in parts, so that an app cannot fill our memory with one.
const MAX_LINE: u64 = 64 * 1024;

/// Passes the output of the worker on, with `label` before each line, and notes when its heap is full.
fn forward<P: AsyncRead + Unpin, S: Sink>(
    pipe: P,
    mut out: S,
    label: String,
    heap_full: Arc<AtomicBool>,
    output: &Output,
) -> impl Future<Output = ()> + use<P, S> {
    let (writing, ended) = (Arc::clone(&output.writing), output.ended.clone());
    async move {
        // As much as a pipe holds.
        let mut lines = BufReader::with_capacity(64 * 1024, pipe);
        let mut ready = label.clone().into_bytes();
        let mut this = 0;
        let mut was_cut = false;
        while let Ok(1..) = (&mut lines)
            .take(MAX_LINE)
            .read_until(b'\n', &mut ready)
            .await
        {
            if String::from_utf8_lossy(&ready[this..]).contains(HEAP_FULL) {
                heap_full.store(true, Ordering::Relaxed);
            }
            if was_cut && ready[this + label.len()..] == *b"\n" {
                // Of the line that we ended already.
                ready.truncate(this);
                was_cut = false;
            } else {
                // The next line in the log can be that of another app.
                was_cut = !label.is_empty() && !ready.ends_with(b"\n");
                if was_cut {
                    ready.push(b'\n');
                }
            }
            // Lines that are here already leave together: each write costs a change of threads.
            if !ready.is_empty() && !lines.buffer().contains(&b'\n') {
                writing.fetch_add(1, Ordering::Relaxed);
                let late = async {
                    ended.cancelled().await;
                    tokio::time::sleep(SLOW_READER).await;
                };
                let is_written = tokio::select! {
                    () = out.write(std::mem::take(&mut ready)) => true,
                    () = late => false,
                };
                writing.fetch_sub(1, Ordering::Relaxed);
                if !is_written {
                    return;
                }
            }
            this = ready.len();
            ready.extend_from_slice(label.as_bytes());
        }
    }
}

/// Handles the messages of a ready worker until it closes the socket.
fn listen(shared: &Arc<Shared>, mut reader: OwnedReadHalf, generation: u64) -> JoinHandle<()> {
    let shared = Arc::clone(shared);
    tokio::spawn(log::of(log::app(), async move {
        loop {
            match receive(&mut reader).await {
                Ok(Some(FromWorker::RevalidateTag(tag))) => {
                    let change = Change::now(tag);
                    revalidated(&shared, &change, generation);
                    (shared.on_tag)(&change, Origin::Worker);
                }
                Ok(Some(FromWorker::TagsHeard { number })) => has_heard(&shared, number),
                Ok(Some(FromWorker::SignalUnhandled)) => {
                    let after = Some(AfterSignal::Unhandled);
                    shared.after_signal.send_replace(after);
                }
                Ok(Some(FromWorker::WaitUntilStart)) => {
                    shared.activity.background(generation, true);
                }
                Ok(Some(FromWorker::WaitUntilEnd)) => {
                    shared.activity.background(generation, false);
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
    }))
}

/// What the app revalidated in an earlier run of the server. Without the file the app works all the same.
fn earlier_tags(shared: &Shared) {
    let (file, earlier) = match tags::File::open(&shared.config.build) {
        Ok(found) => found,
        Err(e) => {
            return log::error(format_args!(
                "what the app revalidates is lost after a restart: {e}"
            ));
        }
    };
    for change in earlier {
        (shared.on_tag)(&change, Origin::File);
        revalidated(shared, &change, 0);
    }
    let mut tags = shared.tags.lock().unwrap_or_else(PoisonError::into_inner);
    tags.file = Some(file);
}

/// Keeps the tag for the next worker. When a replaced worker sent it, the current one hears of it too.
/// The other way round there is no message: a replaced worker only finishes the requests that it has.
/// The last message wins, as in the one map of `next start`. The times in it do not tell the order:
/// `expired` can be in the future.
fn revalidated(shared: &Shared, change: &Change, generation: u64) -> u64 {
    let mut tags = shared.tags.lock().unwrap_or_else(PoisonError::into_inner);
    tags.last += 1;
    let number = tags.last;
    tags.by_name.insert(
        change.tag.tag.clone(),
        Revalidated {
            number,
            generation,
            change: change.clone(),
        },
    );
    let Tags { by_name, file, .. } = &mut *tags;
    if let Some(open) = file
        && let Err(e) = open.add(change, by_name.values().map(|t| &t.change))
    {
        // Once: a full disk would fill the log too.
        log::error(format_args!(
            "what the app revalidates from now on is lost after a restart: {e}"
        ));
        *file = None;
    }
    if generation < shared.latest.load(Ordering::Relaxed) {
        shared.late_tag.send_replace(number);
    }
    number
}

fn has_heard(shared: &Shared, number: u64) {
    shared
        .heard
        .send_modify(|heard| *heard = number.max(*heard));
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

/// Ends the worker after its work. Kills it when the server cannot wait any longer, or after `most`.
async fn drain(running: &mut Running, shared: &Shared, most: Option<Duration>) {
    if let Some(alive) = &running.alive {
        alive.look();
    }
    let mut signal = shared.signal.subscribe();
    pass_signal(running, shared);
    // An error means that the worker is gone already.
    let _ = running.control.send(ToWorker::Drain);
    let mut deadline = shared.deadline.subscribe();
    let late = async {
        let own = async {
            match most {
                Some(most) => tokio::time::sleep(most).await,
                None => std::future::pending().await,
            }
        };
        let server = async {
            let at = deadline.wait_for(Option::is_some).await.map(|at| *at);
            // An error: the supervisor is gone, and nobody waits for the worker any more.
            if let Ok(Some(at)) = at {
                sleep_until(at).await;
            }
        };
        tokio::select! {
            () = own => {}
            () = server => {}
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
            Ok(()) = signal.changed() => pass_signal(running, shared),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each write.
    impl Sink for &mut Vec<Vec<u8>> {
        async fn write(&mut self, text: Vec<u8>) {
            self.push(text);
        }
    }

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
            name: Arc::default(),
            sleep: Sleep::Never,
            queue_limit: None,
            runtime: PathBuf::new(),
            flags: vec![],
            heap: None,
            script: PathBuf::new(),
            build: PathBuf::new(),
            env: vec![],
            start_timeout: Duration::ZERO,
            manual_signals: false,
            keep_revalidations: false,
            store: None,
            memory_cache: None,
        };
        let shared = Shared::new(config, Box::new(|_, _| {}));
        shared.latest.store(2, Ordering::Relaxed);
        // The first one of the new worker ends in a year, the one of the old worker at once.
        let change = |expired| Change::now(tag(expired));
        revalidated(&shared, &change(1000.0 + 31_536_000_000.0), 2);
        revalidated(&shared, &change(6000.0), 1);
        assert_eq!(*shared.late_tag.borrow(), 2);
        assert_eq!(tags_after(&shared, 1, 2), (2, vec![tag(6000.0)]));
    }

    #[tokio::test]
    async fn app_2_what_an_app_leaves_behind_is_gone_also_when_the_server_is_the_first_process() {
        // As in a container without an init: orphans become our children.
        let own = rustix::process::getpid();
        rustix::process::set_child_subreaper(Some(own)).expect("allowed");
        for (script, most) in [
            ("sleep 100 & sleep 100 &", LAST_WORDS / 2),
            // This one ignores SIGTERM.
            ("trap '' TERM; sleep 100 &", LAST_WORDS * 2),
        ] {
            let mut child = Command::new("sh")
                .args(["-c", script])
                .process_group(0)
                .spawn()
                .expect("starts");
            let group = child.id().and_then(|id| Pid::from_raw(id.try_into().ok()?));
            child.wait().await.expect("ends");
            let begin = Instant::now();
            end_group(Sleep::AlwaysOn { drain: LAST_WORDS }, group).await;
            assert!(begin.elapsed() < most, "{script}: {:?}", begin.elapsed());
            let left = test_kill_process_group(group.expect("a process"));
            assert!(left.is_err(), "{script}");
        }
    }

    #[tokio::test]
    async fn app_1_each_part_of_a_long_line_names_its_app() {
        let input = format!("{}\nshort\nno end", "x".repeat(150_000));
        let mut out = vec![];
        let label = "[a] ".to_owned();
        let label_length = label.len();
        forward(
            input.as_bytes(),
            &mut out,
            label,
            Arc::default(),
            &Output::default(),
        )
        .await;
        let out = String::from_utf8(out.concat()).expect("text");
        assert!(out.ends_with("\n[a] short\n[a] no end\n"));
        // Whole lines, so that no line of another app can come between the parts.
        let most = label_length + usize::try_from(MAX_LINE).expect("small");
        assert!(
            out.lines()
                .all(|line| line.starts_with("[a] ") && line.len() <= most)
        );
        assert_eq!(out.matches('x').count(), 150_000);
        // As `next start`, `start` changes nothing.
        let mut same = vec![];
        forward(
            input.as_bytes(),
            &mut same,
            String::new(),
            Arc::default(),
            &Output::default(),
        )
        .await;
        assert_eq!(same.concat(), input.as_bytes());
    }

    #[tokio::test]
    async fn app_1_the_end_of_a_line_that_was_cut_is_no_line_of_its_own() {
        let part = "x".repeat(usize::try_from(MAX_LINE).expect("small"));
        for (input, expected) in [
            (format!("{part}\n"), format!("[a] {part}\n")),
            (
                format!("{part}\n\nnext\n"),
                format!("[a] {part}\n[a] \n[a] next\n"),
            ),
        ] {
            let mut out = vec![];
            forward(
                input.as_bytes(),
                &mut out,
                "[a] ".to_owned(),
                Arc::default(),
                &Output::default(),
            )
            .await;
            assert!(out.concat() == expected.as_bytes(), "{} bytes", input.len());
        }
    }

    #[tokio::test]
    async fn app_1_lines_that_wait_leave_together() {
        let input = "a line of an app\n".repeat(1000);
        let mut out = vec![];
        let label = "[a] ".to_owned();
        forward(
            input.as_bytes(),
            &mut out,
            label,
            Arc::default(),
            &Output::default(),
        )
        .await;
        assert!(out.len() < 10, "{} writes", out.len());
    }
}
