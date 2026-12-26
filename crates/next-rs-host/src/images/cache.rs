//! The images that the server made, on disk (CAC-7). One file for each: a line that describes it, and
//! then the image. As in `ImageOptimizerCache` the names come from the request, so they stay after a
//! restart and after the next build.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use next_rs_image::Format;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    /// What the answer tells the browser, in seconds.
    pub max_age: i64,
    /// Milliseconds since 1970. After it the image is made again.
    pub expire_at: i64,
    pub etag: String,
    /// Of the source. The same as `etag` when nothing changed the image.
    pub upstream_etag: String,
    pub extension: String,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub head: Head,
    pub format: Format,
    pub body: Bytes,
}

impl Entry {
    pub fn is_stale(&self) -> bool {
        now() > self.head.expire_at
    }
}

pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    i64::try_from(since.unwrap_or_default().as_millis()).unwrap_or(i64::MAX)
}

/// The sizes of the files, and which of them nobody used for the longest time.
#[derive(Default)]
struct Usage {
    limit: u64,
    total: u64,
    clock: u64,
    /// By name: the size and the time of the last use.
    files: HashMap<String, (u64, u64)>,
    order: BTreeMap<u64, String>,
}

impl Usage {
    fn touch(&mut self, name: &str, size: u64) {
        self.forget(name);
        self.clock += 1;
        self.total += size;
        self.files.insert(name.to_owned(), (size, self.clock));
        self.order.insert(self.clock, name.to_owned());
    }

    fn forget(&mut self, name: &str) {
        if let Some((size, time)) = self.files.remove(name) {
            self.total -= size;
            self.order.remove(&time);
        }
    }

    /// The names to delete, so that the rest fits.
    fn too_many(&mut self) -> Vec<String> {
        let mut names = vec![];
        while self.total > self.limit
            && let Some((_, name)) = self.order.first_key_value()
        {
            let name = name.clone();
            self.forget(&name);
            names.push(name);
        }
        names
    }
}

pub struct Cache {
    folder: PathBuf,
    limit: Option<u64>,
    usage: OnceLock<Mutex<Usage>>,
    /// For the names of files that are not complete.
    count: AtomicU64,
}

/// A file that is not complete belongs to a server that writes it now, or to one that crashed.
const PART: &str = ".part";
const ABANDONED: Duration = Duration::from_mins(10);

impl Cache {
    /// `limit` in bytes. `None`: half of what the disk has free, as `getOrInitDiskLRU`.
    pub fn new(folder: PathBuf, limit: Option<u64>) -> Self {
        Self {
            folder,
            limit,
            usage: OnceLock::new(),
            count: AtomicU64::new(0),
        }
    }

    pub async fn get(self: &Arc<Self>, name: &str) -> Option<Entry> {
        let (cache, name) = (Arc::clone(self), name.to_owned());
        let read = move || {
            let data = fs::read(cache.folder.join(&name)).ok()?;
            let size = data.len() as u64;
            let entry = parse(data)?;
            // Another server with the same folder can have made it.
            cache.with_usage(|usage| usage.touch(&name, size));
            Some(entry)
        };
        tokio::task::spawn_blocking(read).await.ok()?
    }

    pub async fn set(self: &Arc<Self>, name: &str, entry: Entry) -> io::Result<()> {
        let (cache, name) = (Arc::clone(self), name.to_owned());
        let write = move || cache.write(&name, &entry);
        tokio::task::spawn_blocking(write).await?
    }

    fn write(&self, name: &str, entry: &Entry) -> io::Result<()> {
        let mut head = serde_json::to_vec(&entry.head)?;
        head.push(b'\n');
        let size = (head.len() + entry.body.len()) as u64;
        fs::create_dir_all(&self.folder)?;
        if self.with_usage(|usage| size > usage.limit) {
            return Err(io::Error::other(format!(
                "{size} bytes are more than all images may have"
            )));
        }
        // A reader gets the old file or the new one, never a part.
        let count = self.count.fetch_add(1, Ordering::Relaxed);
        let part = format!("{name}-{}-{count}{PART}", std::process::id());
        let part = self.folder.join(part);
        let written = fs::File::create(&part)
            .and_then(|mut file| {
                file.write_all(&head)?;
                file.write_all(&entry.body)
            })
            .and_then(|()| fs::rename(&part, self.folder.join(name)));
        if written.is_err() {
            let _ = fs::remove_file(&part);
        }
        written?;
        let old = self.with_usage(|usage| {
            usage.touch(name, size);
            usage.too_many()
        });
        for name in old {
            let _ = fs::remove_file(self.folder.join(name));
        }
        Ok(())
    }

    fn with_usage<T>(&self, f: impl FnOnce(&mut Usage) -> T) -> T {
        let usage = self.usage.get_or_init(|| Mutex::new(self.look()));
        f(&mut usage.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// What earlier servers left.
    fn look(&self) -> Usage {
        let mut usage = Usage {
            limit: self.limit.unwrap_or_else(|| half_of_free(&self.folder)),
            ..Usage::default()
        };
        let mut found = vec![];
        for file in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let (Ok(name), Ok(meta)) = (file.file_name().into_string(), file.metadata()) else {
                continue;
            };
            if name.ends_with(PART) {
                let age = meta.modified().ok().and_then(|t| t.elapsed().ok());
                if is_ours(&name) && age.is_some_and(|age| age > ABANDONED) {
                    let _ = fs::remove_file(file.path());
                }
            } else if let Some(head) = read_head(&file.path()) {
                found.push((head.expire_at, name, meta.len()));
            } else if is_ours(&name) {
                let _ = fs::remove_file(file.path());
            }
        }
        found.sort_unstable();
        for (_, name, size) in found {
            usage.touch(&name, size);
        }
        for name in usage.too_many() {
            let _ = fs::remove_file(self.folder.join(name));
        }
        usage
    }
}

/// Whether a file has a name that we give: a SHA-256 in Base64 for URLs, and for a part more after it. Anything
/// else in the folder belongs to somebody else, and stays.
fn is_ours(name: &str) -> bool {
    const LENGTH: usize = 43;
    let is_letter = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let (hash, rest) = name.as_bytes().split_at(name.len().min(LENGTH));
    hash.len() == LENGTH
        && hash.iter().all(is_letter)
        && (rest.is_empty() || (rest[0] == b'-' && name.ends_with(PART)))
}

fn half_of_free(folder: &Path) -> u64 {
    // The folder may not exist yet.
    let known = folder
        .ancestors()
        .find_map(|dir| rustix::fs::statvfs(dir).ok());
    known.map_or(0, |disk| disk.f_bavail.saturating_mul(disk.f_frsize) / 2)
}

fn read_head(path: &Path) -> Option<Head> {
    let mut start = Vec::with_capacity(4096);
    // The ETag of another server is in it, so there is no exact limit.
    let file = fs::File::open(path).ok()?;
    file.take(64 * 1024).read_to_end(&mut start).ok()?;
    let end = start.iter().position(|b| *b == b'\n')?;
    serde_json::from_slice(&start[..end]).ok()
}

fn parse(data: Vec<u8>) -> Option<Entry> {
    let end = data.iter().position(|b| *b == b'\n')?;
    let head: Head = serde_json::from_slice(&data[..end]).ok()?;
    let body = Bytes::from(data).slice(end + 1..);
    let format = Format::from_extension(&head.extension)?;
    (!body.is_empty()).then_some(Entry { head, format, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(size: usize, expire_at: i64) -> Entry {
        Entry {
            head: Head {
                max_age: 60,
                expire_at,
                etag: "e".into(),
                upstream_etag: "u".repeat(5000),
                extension: "webp".into(),
            },
            format: Format::Webp,
            body: vec![b'\n'; size].into(),
        }
    }

    fn names(folder: &Path) -> Vec<String> {
        let files = fs::read_dir(folder).expect("folder").flatten();
        let names = files.filter_map(|f| f.file_name().into_string().ok());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn cac_7_images_stay_after_a_restart() {
        let folder = tempfile::tempdir().expect("folder");
        let open = || Arc::new(Cache::new(folder.path().join("a/b"), None));
        let cache = open();
        assert!(cache.get("x").await.is_none());
        cache.set("x", entry(3, now() + 9000)).await.expect("saved");
        let found = open().get("x").await.expect("found");
        assert_eq!((&found.body[..], found.is_stale()), (&b"\n\n\n"[..], false));
        assert_eq!(found.head, entry(3, found.head.expire_at).head);
        open().set("x", entry(4, 1)).await.expect("saved");
        assert!(cache.get("x").await.expect("found").is_stale());
        assert_eq!(names(&folder.path().join("a/b")), ["x"]);
    }

    #[tokio::test]
    async fn cac_6_the_images_that_nobody_wants_go_first() {
        let folder = tempfile::tempdir().expect("folder");
        let limit = Some(21_000);
        let open = || Arc::new(Cache::new(folder.path().to_owned(), limit));
        let cache = open();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            let entry = entry(1000, i64::try_from(i).expect("small"));
            cache.set(name, entry).await.expect("saved");
        }
        assert!(cache.get("a").await.is_some());
        cache.set("d", entry(1000, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["a", "c", "d"]);
        // A server that starts knows only which expires first.
        fs::write(folder.path().join("B".repeat(43)), "x").expect("file");
        let cache = open();
        cache.set("e", entry(1000, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["c", "d", "e"]);
        assert!(cache.set("f", entry(30_000, 9)).await.is_err());
        assert_eq!(names(folder.path()), ["c", "d", "e"]);
    }

    #[tokio::test]
    async fn cac_6_the_images_of_another_server_count() {
        let folder = tempfile::tempdir().expect("folder");
        let open = || Arc::new(Cache::new(folder.path().to_owned(), Some(21_000)));
        let (ours, theirs) = (open(), open());
        ours.set("a", entry(1000, 9)).await.expect("saved");
        for name in ["b", "c"] {
            theirs.set(name, entry(1000, 9)).await.expect("saved");
            assert!(ours.get(name).await.is_some());
        }
        ours.set("d", entry(1000, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["b", "c", "d"]);
    }

    #[tokio::test]
    async fn sec_4_files_of_somebody_else_stay() {
        let folder = tempfile::tempdir().expect("folder");
        let part = format!("{}-1-0{PART}", "b".repeat(43));
        let long_ago = SystemTime::now() - 2 * ABANDONED;
        for name in ["notes.txt", "movie.part", &part, &"a".repeat(43)] {
            let file = fs::File::create(folder.path().join(name)).expect("file");
            file.set_modified(long_ago).expect("a time");
        }
        let cache = Arc::new(Cache::new(folder.path().to_owned(), None));
        cache.set("x", entry(3, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["movie.part", "notes.txt", "x"]);
    }
}
