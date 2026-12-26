//! `next-rs optimize-image`: makes one image, from stdin to stdout. `next-rs start` runs it, so that a
//! source that is made to do harm meets a process that has little and ends soon (SEC-7).

use std::io::{Read as _, Write as _};
use std::process::ExitCode;

use next_rs_image::{Job, transform};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Much more than the largest image that Next.js allows needs: 268 million pixels.
const MEMORY: u64 = 4 << 30;

pub fn run(args: &[&str]) -> ExitCode {
    match make(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // The parent reads it, and may be gone.
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

fn make(args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let job = Job::from_args(args).ok_or("this command is only for next-rs itself")?;
    confine(&job);
    let mut source = vec![];
    std::io::stdin().lock().read_to_end(&mut source)?;
    let image = transform(&source, &job)?;
    std::io::stdout().lock().write_all(&image)?;
    Ok(())
}

/// Takes from this process what it does not need. Each step is on top of the limits of the decoders, so
/// one that the system refuses is no reason to stop.
fn confine(job: &Job) {
    // When memory runs out, this process goes first, and not the server or the app.
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    // The requests of the app need the processor more.
    let _ = rustix::process::nice(10);
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    // No new files or connections, no larger files, no core dumps.
    let memory = Rlimit {
        current: Some(MEMORY),
        maximum: Some(MEMORY),
    };
    let _ = setrlimit(Resource::As, memory);
    if job.seconds > 0 {
        // Not the time on the clock: this process has to wait when the machine is busy.
        let most = job.processor_seconds();
        // Whoever started the server can have set a lower limit, and that one counts.
        let theirs = getrlimit(Resource::Cpu);
        let time = Rlimit {
            current: Some(theirs.current.map_or(most, |current| most.min(current))),
            maximum: theirs.maximum,
        };
        let _ = setrlimit(Resource::Cpu, time);
    }
    for resource in [Resource::Nofile, Resource::Fsize, Resource::Core] {
        let _ = setrlimit(resource, none);
    }
    // The last step: the others need more than it leaves.
    if let Err(e) = crate::filter::apply() {
        let _ = writeln!(
            std::io::stderr(),
            "images are made without a filter for system calls: {e}"
        );
    }
}
