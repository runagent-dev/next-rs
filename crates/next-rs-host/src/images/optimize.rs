//! Makes an image smaller, in a process of its own.
//!
//! Each image comes from outside, and to decode it takes much memory. A process of its own gives the
//! memory back at once, can be stopped when it takes too long, and may crash without the server.

use std::fmt;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use bytes::Bytes;
use next_rs_image::Job;
use rustix::process::Signal;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::timeout;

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

pub struct Optimizer {
    /// This program, for `next_rs_image::run`.
    program: PathBuf,
    /// How many images at a time.
    slots: Semaphore,
}

impl Optimizer {
    pub fn new(program: PathBuf, concurrency: Option<usize>) -> Self {
        // More at a time only cost more memory. The processes are polite (`nice`), so requests go first.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let slots = concurrency.unwrap_or(cores.clamp(1, 4));
        Self {
            program,
            slots: Semaphore::new(slots.min(Semaphore::MAX_PERMITS)),
        }
    }

    pub async fn run(&self, source: Bytes, job: &Job) -> Result<Bytes, Failed> {
        let slot = self.slots.acquire().await;
        let _slot = slot.map_err(|e| Failed::now(&io::Error::other(e)))?;
        let work = self.work(source, job);
        if job.seconds == 0 {
            return work.await;
        }
        // The process limits its own processor time (`next-rs optimize-image`). When it takes this long and
        // is not at that limit, the machine is busy, and not the image at fault.
        let limit = Duration::from_secs(job.seconds.saturating_mul(4));
        // The end of the future ends the process.
        timeout(limit, work).await.unwrap_or_else(|_| {
            Err(Failed {
                why: format!("the machine was too busy for it for {} s", limit.as_secs()),
                is_short: true,
            })
        })
    }

    async fn work(&self, source: Bytes, job: &Job) -> Result<Bytes, Failed> {
        let done = self.child(source, job).await;
        let (status, image, why) = done.map_err(|e| Failed::now(&e))?;
        if status.success() && !image.is_empty() && image.len() as u64 <= MOST {
            return Ok(image.into());
        }
        let why = String::from_utf8_lossy(&why);
        // Someone stops the server with all of its processes, or the system ran out of memory. Other
        // signals come from the image: the process crashed.
        let from_outside = [Signal::TERM, Signal::INT, Signal::HUP, Signal::KILL];
        let signal = status.signal();
        Err(Failed {
            why: format!("{} ({status})", why.trim()),
            is_short: from_outside.iter().any(|s| signal == Some(s.as_raw())),
        })
    }

    async fn child(&self, source: Bytes, job: &Job) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
        let mut child = Command::new(&self.program)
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
            .spawn()?;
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
}
