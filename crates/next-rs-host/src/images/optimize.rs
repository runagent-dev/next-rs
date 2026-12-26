//! Makes an image smaller, in a process of its own.
//!
//! Each image comes from outside, and to decode it takes much memory. A process of its own gives the
//! memory back at once, can be stopped when it takes too long, and may crash without the server.

use std::fmt;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use next_rs_image::Job;
use rustix::process::Signal;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::complain;

/// The most bytes that an optimized image can have.
const MOST: u64 = 256 << 20;

/// Why there is no optimized image.
#[derive(Debug)]
pub struct Failed {
    why: String,
    /// Because of the moment, not because of the image: another try can succeed.
    pub is_short: bool,
}

impl Failed {
    fn now(e: &io::Error) -> Self {
        Self {
            why: e.to_string(),
            is_short: true,
        }
    }
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)
    }
}

/// The right to make an image, for all apps of `next-rs serve` together: each has slots of its own, and many
/// apps at once would need the memory of many times as many images.
pub fn shared_slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(cores().max(4)))
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

pub struct Optimizer {
    /// This program, for `next_rs_image::run`.
    program: PathBuf,
    /// How many images at a time.
    slots: Semaphore,
    /// The slots of all apps together, when there are more.
    pub shared: Option<Arc<Semaphore>>,
    /// How many threads make one image. `getSharp` takes half of the processors too.
    pub threads: usize,
    /// What a process said although it made its image: that the system gives it less protection. The log has it
    /// once, because each image says it.
    warning: OnceLock<String>,
}

impl Optimizer {
    pub fn new(program: PathBuf, concurrency: Option<usize>) -> Self {
        // More at a time only cost more memory. The processes are polite (`nice`), so requests go first.
        let cores = cores();
        let slots = concurrency.unwrap_or(cores.clamp(1, 4));
        Self {
            program,
            slots: Semaphore::new(slots.min(Semaphore::MAX_PERMITS)),
            shared: None,
            threads: (cores / 2).clamp(1, 8),
            warning: OnceLock::new(),
        }
    }

    pub async fn run(&self, source: Bytes, job: &Job) -> Result<Bytes, Failed> {
        let slot = self.slots.acquire().await;
        let _slot = slot.map_err(|e| Failed::now(&io::Error::other(e)))?;
        // After the own slot, so that an app with many images waits for itself first.
        let _shared = match &self.shared {
            Some(slots) => Some(slots.acquire().await),
            None => None,
        };
        let mut child = self.start(job).map_err(|e| Failed::now(&e))?;
        let id = child.id();
        let work = self.work(&mut child, source);
        if job.seconds == 0 {
            return work.await;
        }
        // The process limits its own processor time (`next-rs optimize-image`), but one thread alone does not
        // reach the limit of all.
        let limit = Duration::from_secs(job.clock_seconds());
        if let Ok(done) = timeout(limit, work).await {
            return done;
        }
        // The process ends with `child`. Without much processor time the machine was busy, and the image is
        // not at fault.
        let used = id.and_then(processor_time).unwrap_or_default();
        let waited = id.and_then(waiting_time).unwrap_or_default();
        Err(Failed {
            why: format!(
                "not done after {} s, with {} s of processor time",
                limit.as_secs(),
                used.as_secs()
            ),
            is_short: is_busy(used, waited, limit),
        })
    }

    fn start(&self, job: &Job) -> io::Result<Child> {
        Command::new(&self.program)
            .arg(next_rs_image::COMMAND)
            .args(job.to_args())
            // It needs nothing of the app, whose secrets are here (SEC-1).
            .env_clear()
            .current_dir("/")
            // Ctrl-C is for the server, which first finishes its answers.
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    }

    async fn work(&self, child: &mut Child, source: Bytes) -> Result<Bytes, Failed> {
        let done = talk(child, source).await;
        let (status, image, why) = done.map_err(|e| Failed::now(&e))?;
        let why = String::from_utf8_lossy(&why);
        let why = why.trim();
        if status.success() && !image.is_empty() && image.len() as u64 <= MOST {
            if !why.is_empty() && self.warning.set(why.to_owned()).is_ok() {
                complain(format_args!("{why}"));
            }
            return Ok(image.into());
        }
        // Someone stops the server with all of its processes, or the system ran out of memory. Other
        // signals come from the image: the process crashed.
        let from_outside = [Signal::TERM, Signal::INT, Signal::HUP, Signal::KILL];
        let signal = status.signal();
        Err(Failed {
            why: format!("{why} ({status})"),
            is_short: from_outside.iter().any(|s| signal == Some(s.as_raw())),
        })
    }
}

/// Whether the machine had little time for a process that did not end in `limit`.
fn is_busy(used: Duration, waited: Duration, limit: Duration) -> bool {
    used < limit / 2 || waited > used
}

/// How long the threads of a process were ready to run and had no processor, where `/proc` says it.
fn waiting_time(id: u32) -> Option<Duration> {
    let threads = std::fs::read_dir(format!("/proc/{id}/task"))
        .ok()?
        .flatten();
    let waited = threads.filter_map(|thread| {
        let text = std::fs::read_to_string(thread.path().join("schedstat")).ok()?;
        text.split(' ').nth(1)?.parse::<u64>().ok()
    });
    Some(Duration::from_nanos(waited.sum()))
}

/// How much processor time a process has used, where `/proc` says it.
fn processor_time(id: u32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The name of the program can have spaces. After it, `utime` and `stime` are fields 12 and 13.
    let (_, rest) = stat.rsplit_once(") ")?;
    let mut times = rest.split(' ').skip(11).map(str::parse::<u64>);
    let ticks = times.next()?.ok()? + times.next()?.ok()?;
    let second = rustix::param::clock_ticks_per_second();
    Some(Duration::from_millis(ticks * 1000 / second.max(1)))
}

async fn talk(child: &mut Child, source: Bytes) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let missing = || io::Error::other("the process has no pipe");
    let mut stdin = child.stdin.take().ok_or_else(missing)?;
    let mut stdout = child.stdout.take().ok_or_else(missing)?.take(MOST + 1);
    let mut stderr = child.stderr.take().ok_or_else(missing)?.take(4096);
    let (mut image, mut why) = (vec![], vec![]);
    let send = async {
        // When it stops early, its status says why.
        let _ = stdin.write_all(&source).await;
        drop(stdin);
    };
    let read = async {
        let read = stdout.read_to_end(&mut image).await;
        // A process that has more to say gets an error, and ends.
        drop(stdout);
        read
    };
    let ((), image_read, why_read) = tokio::join!(send, read, stderr.read_to_end(&mut why));
    let status = child.wait().await?;
    image_read?;
    why_read?;
    Ok((status, image, why))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use next_rs_image::Format;

    use super::*;

    #[tokio::test]
    async fn cac_7_an_image_without_processor_time_is_tried_again() {
        // `exec`, so that the end of the process ends all of it.
        let (_folder, optimizer) = with_program("exec sleep 60");
        let failed = optimizer.run(Bytes::from_static(b"x"), &job()).await;
        assert!(failed.expect_err("too slow").is_short);
    }

    #[tokio::test]
    async fn sec_7_a_process_with_less_protection_says_so() {
        let (_folder, optimizer) = with_program("cat; echo no filter >&2");
        for _ in 0..2 {
            let image = optimizer.run(Bytes::from_static(b"x"), &job()).await;
            assert_eq!(image.expect("an image"), "x");
        }
        assert_eq!(
            optimizer.warning.get().map(String::as_str),
            Some("no filter")
        );
    }

    /// An optimizer that runs this script.
    fn with_program(script: &str) -> (tempfile::TempDir, Optimizer) {
        let folder = tempfile::tempdir().expect("folder");
        let program = folder.path().join("program");
        let script = format!("#!/bin/sh\nPATH=/bin:/usr/bin\n{script}\n");
        std::fs::write(&program, script).expect("a file");
        let rights = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&program, rights).expect("a program");
        (folder, Optimizer::new(program, None))
    }

    fn job() -> Job {
        Job {
            from: Format::Png,
            to: Format::Webp,
            width: 64,
            quality: 75,
            max_input_pixels: 0,
            mozjpeg: true,
            seconds: 1,
            threads: 8,
        }
    }

    #[test]
    fn cac_7_a_slow_image_is_not_the_fault_of_the_machine() {
        let seconds = Duration::from_secs;
        assert!(is_busy(seconds(1), seconds(0), seconds(28)));
        assert!(!is_busy(seconds(27), seconds(1), seconds(28)));
        // Eight threads that shared one processor.
        assert!(is_busy(seconds(19), seconds(150), seconds(28)));
        // The time comes from the system, and grows with the work.
        let used = || processor_time(std::process::id()).expect("a time");
        let start = used();
        while used() < start + Duration::from_millis(50) {}
        assert!(waiting_time(std::process::id()).is_some());
    }
}
