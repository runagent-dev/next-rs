//! The system calls that the process of an image has left (SEC-7): memory, threads, and what is open
//! already. A decoder that someone takes over can send no signal to the server, read no memory of another
//! process, open nothing, connect to nothing and start nothing.

use std::collections::BTreeMap;
use std::error::Error;

use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, apply_filter,
};

/// What Rust, glibc and musl use for memory, threads, locks, time and the end of a process.
const ALLOWED: &[libc::c_long] = &[
    libc::SYS_read,
    libc::SYS_readv,
    libc::SYS_write,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_brk,
    libc::SYS_mremap,
    libc::SYS_munmap,
    libc::SYS_madvise,
    libc::SYS_futex,
    libc::SYS_rseq,
    libc::SYS_set_robust_list,
    libc::SYS_sigaltstack,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_restart_syscall,
    libc::SYS_sched_getaffinity,
    libc::SYS_sched_yield,
    libc::SYS_clock_gettime,
    libc::SYS_clock_nanosleep,
    libc::SYS_nanosleep,
    libc::SYS_getrandom,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// Leaves this thread, and the threads that it starts, only what an image needs. For good.
pub fn apply() -> Result<(), Box<dyn Error>> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> =
        ALLOWED.iter().map(|&call| (call, vec![])).collect();
    let only = |argument, op, value| -> Result<_, Box<dyn Error>> {
        let condition = SeccompCondition::new(argument, SeccompCmpArgLen::Dword, op, value)?;
        Ok(vec![SeccompRule::new(vec![condition])?])
    };
    // Memory that is data stays data.
    let executable = libc::PROT_EXEC.unsigned_abs().into();
    for call in [libc::SYS_mmap, libc::SYS_mprotect] {
        rules.insert(call, only(2, SeccompCmpOp::MaskedEq(executable), 0)?);
    }
    // A thread, not a process. The flags of `clone3` are in memory, where a filter cannot look; the C libraries
    // take `clone` when the system does not know `clone3`.
    let thread = libc::CLONE_THREAD.unsigned_abs().into();
    rules.insert(
        libc::SYS_clone,
        only(0, SeccompCmpOp::MaskedEq(thread), thread)?,
    );
    // A panic ends in a signal to itself.
    let own = std::process::id().into();
    rules.insert(libc::SYS_tgkill, only(0, SeccompCmpOp::Eq, own)?);
    // What is not allowed looks as if the system did not have it.
    let missing = SeccompAction::Errno(libc::ENOSYS.unsigned_abs());
    let architecture = std::env::consts::ARCH.try_into()?;
    let filter = SeccompFilter::new(rules, missing, SeccompAction::Allow, architecture)?;
    apply_filter(&BpfProgram::try_from(filter)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Error as IoError;
    use std::process::Command;

    use rustix::process::{Pid, getppid, test_kill_process};

    use super::*;

    /// The filter is for one thread and its children, so the test itself keeps its rights.
    #[test]
    fn sec_7_a_filtered_thread_has_only_memory_and_threads() {
        let parent = getppid().or_else(|| Pid::from_raw(1)).expect("a process");
        let test = std::thread::spawn(move || {
            apply().expect("a filter");
            let missing = Some(libc::ENOSYS);
            let error = |result: Result<(), IoError>| result.expect_err("refused").raw_os_error();
            let signal = test_kill_process(parent).map_err(IoError::from);
            assert_eq!(error(signal), missing);
            assert_eq!(
                error(std::fs::File::open("/proc/self/status").map(drop)),
                missing
            );
            assert_eq!(
                error(std::net::TcpListener::bind("127.0.0.1:0").map(drop)),
                missing
            );
            assert!(Command::new("/bin/true").status().is_err());
            // A thread, with memory of its own.
            let sum =
                std::thread::spawn(|| vec![1_u8; 1 << 22].iter().map(|&b| u32::from(b)).sum());
            let sum: u32 = sum.join().expect("a thread");
            assert_eq!(sum, 1 << 22);
        });
        test.join().expect("the filtered thread");
        // This thread has no filter.
        assert!(test_kill_process(parent).is_ok());
    }
}
