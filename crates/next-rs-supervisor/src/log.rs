//! The log of the server: standard error, and standard output for what a user waits for.
//!
//! `eprintln!` panics when nobody reads the output any more, for example after a log collector
//! restarted. A server must not stop for that, so a line that cannot be written is lost.

use std::fmt;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

tokio::task_local! {
    /// The app that a task works for, when the server has more than one.
    static APP: Arc<str>;
}

/// Runs `work`, whose lines name `app`. An empty name adds nothing. A task that `work` spawns needs
/// its own call.
pub async fn of<T>(app: Arc<str>, work: impl Future<Output = T>) -> T {
    APP.scope(app, work).await
}

/// The app of this task, for one that it spawns.
#[must_use]
pub fn app() -> Arc<str> {
    APP.try_with(Arc::clone).unwrap_or_default()
}

/// What stands before a line of `app`.
pub(crate) fn label(app: &str) -> String {
    if app.is_empty() {
        String::new()
    } else {
        format!("[{app}] ")
    }
}

/// Lines that wait for a slow reader. With more, new ones are lost.
const MAX_WAITING: usize = 1024;

enum Entry {
    Error(String),
    Info(String),
    /// Says that everything before it is written.
    Flush(SyncSender<()>),
}

/// How many lines were lost since the last one that was written.
static LOST: AtomicU64 = AtomicU64::new(0);

/// A thread writes the lines, because a reader that is stuck must not hold up a request or a stop.
fn queue() -> Option<&'static SyncSender<Entry>> {
    static QUEUE: OnceLock<Option<SyncSender<Entry>>> = OnceLock::new();
    let start = || {
        let (queue, entries) = sync_channel(MAX_WAITING);
        let thread = std::thread::Builder::new().name("log".to_owned());
        thread
            .spawn(move || write(&entries, &LOST, io::stderr(), io::stdout()))
            .ok()?;
        Some(queue)
    };
    QUEUE.get_or_init(start).as_ref()
}

fn write(
    entries: &Receiver<Entry>,
    lost: &AtomicU64,
    mut errors: impl io::Write,
    mut output: impl io::Write,
) {
    for entry in entries {
        let lost = lost.swap(0, Ordering::Relaxed);
        if lost > 0 {
            let _ = writeln!(errors, "next-rs: {lost} lines of the log are lost");
        }
        let _ = match entry {
            Entry::Error(line) => writeln!(errors, "{line}"),
            Entry::Info(line) => writeln!(output, "{line}"),
            Entry::Flush(done) => done.try_send(()).map_err(io::Error::other),
        };
    }
}

fn add(entry: Entry) {
    if queue().is_none_or(|queue| queue.try_send(entry).is_err()) {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

/// Waits until all lines are written, or for `most`. Before the end of the process.
pub fn flush(most: Duration) {
    let end = Instant::now() + most;
    let (done, is_done) = sync_channel(1);
    while let Some(queue) = queue() {
        let left = end.saturating_duration_since(Instant::now());
        if queue.try_send(Entry::Flush(done.clone())).is_ok() {
            let _ = is_done.recv_timeout(left);
            return;
        }
        if left.is_zero() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Writes one line about something that went wrong.
pub fn error(line: fmt::Arguments<'_>) {
    add(Entry::Error(format!("next-rs: {}{line}", label(&app()))));
}

/// Writes one line of normal output.
pub fn info(line: fmt::Arguments<'_>) {
    add(Entry::Info(format!("next-rs: {}{line}", label(&app()))));
}

/// Where the output of a worker goes.
pub(crate) trait Sink {
    /// Ends when the text is written.
    fn write(&mut self, text: Vec<u8>) -> impl Future<Output = ()> + Send;
}

/// Our own output. One thread for each writes the text of all workers: when nobody reads it, that is the
/// only one that is stuck, and who waits for it can give up.
#[derive(Clone, Copy)]
pub(crate) enum Own {
    Output,
    Error,
}

struct Text {
    text: Vec<u8>,
    /// Dropped when it is written.
    _done: oneshot::Sender<()>,
}

/// Texts that wait for the thread. Each worker has one at most, unless it gave up.
const MAX_TEXTS: usize = 16;

impl Own {
    fn thread(self) -> Option<&'static mpsc::Sender<Text>> {
        static THREADS: [OnceLock<Option<mpsc::Sender<Text>>>; 2] = [const { OnceLock::new() }; 2];
        let start = || {
            let (queue, mut texts) = mpsc::channel::<Text>(MAX_TEXTS);
            let work = move || {
                while let Some(Text { text, _done }) = texts.blocking_recv() {
                    // Nobody may read it any more. Then it is lost.
                    let _ = match self {
                        Self::Output => {
                            let mut out = io::stdout().lock();
                            out.write_all(&text).and_then(|()| out.flush())
                        }
                        Self::Error => io::stderr().write_all(&text),
                    };
                }
            };
            let thread = std::thread::Builder::new().name("output".to_owned());
            thread.spawn(work).ok()?;
            Some(queue)
        };
        THREADS[self as usize].get_or_init(start).as_ref()
    }
}

impl Sink for Own {
    async fn write(&mut self, text: Vec<u8>) {
        let (done, is_done) = oneshot::channel();
        if let Some(thread) = self.thread()
            && thread.send(Text { text, _done: done }).await.is_ok()
        {
            // It says nothing, and goes away.
            let _ = is_done.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_4_the_log_says_how_many_lines_were_lost() {
        let (queue, entries) = sync_channel(2);
        for line in ["one", "two"] {
            queue.send(Entry::Error(line.to_owned())).expect("room");
        }
        drop(queue);
        let (mut errors, mut output) = (vec![], vec![]);
        write(&entries, &AtomicU64::new(3), &mut errors, &mut output);
        let errors = String::from_utf8(errors).expect("text");
        assert_eq!(errors, "next-rs: 3 lines of the log are lost\none\ntwo\n");
        assert_eq!(output, b"");
    }
}
