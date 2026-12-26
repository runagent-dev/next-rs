//! What a process and its children use, from `/proc`. Other systems have no such files: there
//! every number is zero.

use std::fs;
use std::time::Duration;

/// `pid` and every process under it.
fn family(pid: u32) -> Vec<u32> {
    let mut all = vec![pid];
    let mut next = 0;
    while let Some(pid) = all.get(next) {
        let tasks = fs::read_dir(format!("/proc/{pid}/task"));
        for task in tasks.into_iter().flatten().flatten() {
            let children = fs::read_to_string(task.path().join("children")).unwrap_or_default();
            all.extend(
                children
                    .split_whitespace()
                    .filter_map(|n| n.parse::<u32>().ok()),
            );
        }
        next += 1;
    }
    all
}

/// The memory in bytes: the proportional set size, which counts a page that `n` processes share as
/// one `n`-th for each.
#[must_use]
pub fn memory(pid: u32) -> u64 {
    family(pid).into_iter().filter_map(memory_of).sum()
}

/// The memory of this process, without its children.
#[must_use]
pub fn own_memory() -> u64 {
    memory_of(std::process::id()).unwrap_or_default()
}

fn memory_of(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("Pss:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

/// The processor time, with that of children that ended.
#[must_use]
pub fn processor_time(pid: u32) -> Duration {
    let ticks = |pid| {
        let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        ticks_of(&text)
    };
    let ticks: u64 = family(pid).into_iter().filter_map(ticks).sum();
    Duration::from_millis(ticks * 1000 / rustix::param::clock_ticks_per_second())
}

/// `utime`, `stime`, `cutime` and `cstime`. The name of the program comes before them, and can have
/// spaces and parentheses.
fn ticks_of(stat: &str) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(") ")?;
    let fields = rest.split(' ').skip(11).take(4);
    fields.map(|n| n.parse::<u64>().ok()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obs_1_the_processor_time_of_a_program_with_an_odd_name() {
        let stat = "7 (a) R 1 (b) S 1 7 7 0 -1 4194304 100 0 0 0 30 4 5 6 20 0 1 0 99 1 2";
        assert_eq!(ticks_of(stat), Some(45));
        assert_eq!(ticks_of("7 (a) S 1"), Some(0));
        assert_eq!(ticks_of(""), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn obs_1_a_process_uses_memory_and_one_that_is_gone_does_not() {
        assert!(memory(std::process::id()) > 100_000);
        // Above the largest number that Linux gives.
        assert_eq!(memory(u32::MAX), 0);
        assert_eq!(processor_time(u32::MAX), Duration::ZERO);
    }
}
