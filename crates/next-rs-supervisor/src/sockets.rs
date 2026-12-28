//! The folder that holds the sockets of one worker.

use std::fs::{self, File, Permissions, TryLockError};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

const PREFIX: &str = "next-rs-";
const LOCK: &str = "lock";
/// The longest path of a socket: `sun_path` has 104 bytes on macOS and 108 on Linux, with a zero at
/// the end.
const MAX_PATH: usize = 103;
/// A younger folder may belong to a server that did not lock it yet.
const SETTLED: Duration = Duration::from_mins(1);

/// Exists as long as the worker. Only this user can enter it (SEC-5).
pub struct Sockets {
    dir: TempDir,
    /// Held until this process ends, however it ends.
    _lock: File,
}

impl Sockets {
    /// Makes a folder in the first of `parents` where the paths of the sockets are short enough.
    pub fn new(parents: &[PathBuf]) -> io::Result<Self> {
        let mut error = io::Error::other("there is no folder for them");
        for parent in parents {
            match Self::within(parent) {
                Ok(sockets) => return Ok(sockets),
                Err(e) => error = io::Error::new(e.kind(), format!("{}: {e}", parent.display())),
            }
        }
        Err(error)
    }

    fn within(parent: &Path) -> io::Result<Self> {
        // The random part of the name has 6 characters.
        let longest = parent.as_os_str().len() + "/next-rs-123456/control.sock".len();
        if longest > MAX_PATH {
            return Err(io::Error::other("the path is too long for a socket"));
        }
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(parent)?;
        let lock = File::create(dir.path().join(LOCK))?;
        lock.try_lock()?;
        Ok(Self { dir, _lock: lock })
    }

    pub fn http(&self) -> PathBuf {
        self.dir.path().join("http.sock")
    }

    pub fn control(&self) -> PathBuf {
        self.dir.path().join("control.sock")
    }

    pub fn store(&self) -> PathBuf {
        self.dir.path().join("store.sock")
    }
}

/// Where the folder can be: the usual place, and a short path for when that one is too long.
pub fn parents() -> Vec<PathBuf> {
    vec![std::env::temp_dir(), PathBuf::from("/tmp")]
}

/// Removes the folders of servers that were killed and could not do it themselves.
pub fn remove_abandoned(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_name().as_bytes().starts_with(PREFIX.as_bytes()) && is_abandoned(&path) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

fn is_abandoned(dir: &Path) -> bool {
    // Not through a link, and only what `within` could have made: in a folder of another user, `lock`
    // could be a link, or a pipe that waits for ever.
    let is_old = fs::symlink_metadata(dir).is_ok_and(|meta| {
        meta.is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o777 == 0o700
            && meta
                .modified()
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= SETTLED))
    });
    // Only our folders have the file.
    is_old
        && File::options()
            .write(true)
            .open(dir.join(LOCK))
            .is_ok_and(|lock| !matches!(lock.try_lock(), Err(TryLockError::WouldBlock)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn run_1_a_path_that_is_too_long_for_a_socket_is_not_used() {
        let base = tempfile::tempdir().expect("folder");
        let long = base.path().join("x".repeat(90));
        fs::create_dir(&long).expect("folder");
        let sockets = Sockets::new(&[long.clone(), base.path().to_owned()]).expect("sockets");
        assert_eq!(sockets.http().ancestors().nth(2), Some(base.path()));
        let error = Sockets::new(&[long]).err().expect("too long");
        assert!(error.to_string().contains("too long"), "{error}");
    }

    #[test]
    fn run_1_only_the_folder_of_a_dead_server_is_removed() {
        let base = tempfile::tempdir().expect("folder");
        let alive = Sockets::within(base.path()).expect("sockets");
        let age = |dir: &Path| {
            let time = SystemTime::now() - SETTLED * 2;
            File::open(dir)
                .and_then(|dir| dir.set_modified(time))
                .expect("time");
        };
        let make = |name: &str, with_lock: bool| {
            let dir = base.path().join(name);
            fs::create_dir(&dir).expect("folder");
            fs::set_permissions(&dir, Permissions::from_mode(0o700)).expect("mode");
            if with_lock {
                File::create(dir.join(LOCK)).expect("lock");
            }
            dir
        };
        let (dead, new) = (make("next-rs-dead", true), make("next-rs-new", true));
        let (foreign, other) = (make("next-rs-foreign", false), make("other", true));
        // Ours are closed to others. In an open one, `lock` could be a pipe, and opening it would wait
        // for ever.
        let open = make("next-rs-open", true);
        fs::set_permissions(&open, Permissions::from_mode(0o755)).expect("mode");
        for dir in [alive.dir.path(), &dead, &foreign, &other, &open] {
            age(dir);
        }
        remove_abandoned(base.path());
        assert!(!dead.exists());
        for dir in [alive.dir.path(), &new, &foreign, &other, &open] {
            assert!(dir.exists(), "{}", dir.display());
        }
    }
}
