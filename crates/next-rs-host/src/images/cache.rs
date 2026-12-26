//! The images that the server made, on disk (CAC-7). One file for each: a line that describes it, and
//! then the image. As in `ImageOptimizerCache` the names come from the request, so they stay after a
//! restart and after the next build.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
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
            let mut data = vec![];
            open(&cache.folder.join(&name))
                .ok()?
                .read_to_end(&mut data)
                .ok()?;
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
        // When there is such a file already, it is not ours to remove.
        let mut file = fs::File::create_new(&part)?;
        let written = file
            .write_all(&head)
            .and_then(|()| file.write_all(&entry.body))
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
            // The rest belongs to somebody else, and stays.
            if !is_ours(&name) || !meta.is_file() {
                continue;
            }
            if name.ends_with(PART) {
                let age = meta.modified().ok().and_then(|t| t.elapsed().ok());
                if age.is_some_and(|age| age > ABANDONED) {
                    let _ = fs::remove_file(file.path());
                }
            } else if let Some(head) = read_head(&file.path()) {
                found.push((head.expire_at, name, meta.len()));
            } else {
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

/// Whether a file has a name that we give: a SHA-256 in Base64 for URLs, and for a part more after it.
fn is_ours(name: &str) -> bool {
    const LENGTH: usize = 43;
    let is_letter = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let Some((hash, rest)) = name.split_at_checked(LENGTH) else {
        return false;
    };
    let part = rest.strip_prefix('-').and_then(|r| r.strip_suffix(PART));
    let numbers = part.and_then(|part| part.split_once('-'));
    hash.as_bytes().iter().all(is_letter)
        && (rest.is_empty() || numbers.is_some_and(|(id, count)| is_number(id) && is_number(count)))
}

fn half_of_free(folder: &Path) -> u64 {
    // The folder may not exist yet.
    let known = folder
        .ancestors()
        .find_map(|dir| rustix::fs::statvfs(dir).ok());
    known.map_or(0, |disk| disk.f_bavail.saturating_mul(disk.f_frsize) / 2)
}

/// Opens an image. A link could lead out of the build (SEC-4).
fn open(path: &Path) -> io::Result<fs::File> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let flags = i32::try_from(flags.bits()).map_err(io::Error::other)?;
    fs::File::options()
        .read(true)
        .custom_flags(flags)
        .open(path)
}

/// Whether `folder`, which may not exist yet, is in `build` also after all links (SEC-4).
pub fn is_inside(build: &Path, folder: &Path) -> bool {
    // A link to nothing is there too: it could lead somewhere later.
    let known = folder
        .ancestors()
        .find(|path| path.symlink_metadata().is_ok());
    let real = known.and_then(|path| path.canonicalize().ok());
    let build = build.canonicalize();
    real.is_some_and(|real| build.is_ok_and(|build| real.starts_with(build)))
}

fn read_head(path: &Path) -> Option<Head> {
    let mut start = Vec::with_capacity(4096);
    // The ETag of another server is in it, so there is no exact limit.
    open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut start)
        .ok()?;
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

    /// A name in the form of ours.
    fn long(name: &str) -> String {
        format!("{name:_<43}")
    }

    fn names(folder: &Path) -> Vec<String> {
        let files = fs::read_dir(folder).expect("folder").flatten();
        let names = files.filter_map(|f| f.file_name().into_string().ok());
        let mut names: Vec<String> = names.collect();
        names.sort();
        for name in &mut names {
            name.truncate(name.trim_end_matches('_').len());
        }
        names
    }

    #[tokio::test]
    async fn cac_7_images_stay_after_a_restart() {
        let folder = tempfile::tempdir().expect("folder");
        let open = || Arc::new(Cache::new(folder.path().join("a/b"), None));
        let cache = open();
        assert!(cache.get(&long("x")).await.is_none());
        cache
            .set(&long("x"), entry(3, now() + 9000))
            .await
            .expect("saved");
        let found = open().get(&long("x")).await.expect("found");
        assert_eq!((&found.body[..], found.is_stale()), (&b"\n\n\n"[..], false));
        assert_eq!(found.head, entry(3, found.head.expire_at).head);
        open().set(&long("x"), entry(4, 1)).await.expect("saved");
        assert!(cache.get(&long("x")).await.expect("found").is_stale());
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
            cache.set(&long(name), entry).await.expect("saved");
        }
        assert!(cache.get(&long("a")).await.is_some());
        cache.set(&long("d"), entry(1000, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["a", "c", "d"]);
        // A server that starts knows only which expires first.
        fs::write(folder.path().join("B".repeat(43)), "x").expect("file");
        let cache = open();
        cache.set(&long("e"), entry(1000, 9)).await.expect("saved");
        assert_eq!(names(folder.path()), ["c", "d", "e"]);
        assert!(cache.set(&long("f"), entry(30_000, 9)).await.is_err());
        assert_eq!(names(folder.path()), ["c", "d", "e"]);
    }

    #[tokio::test]
    async fn cac_6_the_images_of_another_server_count() {
        let folder = tempfile::tempdir().expect("folder");
        let open = || Arc::new(Cache::new(folder.path().to_owned(), Some(21_000)));
        let (ours, theirs) = (open(), open());
        ours.set(&long("a"), entry(1000, 9)).await.expect("saved");
        for name in ["b", "c"] {
            theirs
                .set(&long(name), entry(1000, 9))
                .await
                .expect("saved");
            assert!(ours.get(&long(name)).await.is_some());
        }
        ours.set(&long("d"), entry(1000, 9)).await.expect("saved");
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
        // Also one that looks like an image, when there is no room, and a link with one of our names.
        fs::write(folder.path().join("link.txt"), "secret").expect("file");
        let link = folder.path().join(long("l"));
        std::os::unix::fs::symlink(folder.path().join("link.txt"), link).expect("a link");
        let cache = || Arc::new(Cache::new(folder.path().to_owned(), Some(6000)));
        cache().set(&long("y"), entry(3, 9)).await.expect("saved");
        let copy = folder.path().join("copy.bin");
        fs::rename(folder.path().join(long("y")), copy).expect("a copy");
        cache().set(&long("x"), entry(3, 9)).await.expect("saved");
        let expected = ["copy.bin", "l", "link.txt", "movie.part", "notes.txt", "x"];
        assert_eq!(names(folder.path()), expected);
        assert!(open(&folder.path().join(long("l"))).is_err());
    }

    #[test]
    fn sec_4_no_images_outside_of_the_build() {
        let (build, other) = (tempfile::tempdir(), tempfile::tempdir());
        let (build, other) = (build.expect("folder"), other.expect("folder"));
        let folder = build.path().join("cache/images");
        assert!(is_inside(build.path(), &folder));
        fs::create_dir(build.path().join("cache")).expect("folder");
        std::os::unix::fs::symlink(other.path(), &folder).expect("a link");
        assert!(!is_inside(build.path(), &folder));
        // A link to what is not there yet.
        fs::remove_dir(other.path()).expect("removed");
        assert!(!is_inside(build.path(), &folder));
    }

    #[tokio::test]
    async fn sec_4_a_part_of_somebody_else_stays() {
        let folder = tempfile::tempdir().expect("folder");
        let part = format!("{}-{}-0{PART}", long("x"), std::process::id());
        fs::write(folder.path().join(&part), "theirs").expect("file");
        let cache = Arc::new(Cache::new(folder.path().to_owned(), None));
        assert!(cache.set(&long("x"), entry(3, 9)).await.is_err());
        let left = fs::read(folder.path().join(&part)).expect("still there");
        assert_eq!(left, b"theirs");
        // The next name is free.
        cache.set(&long("x"), entry(3, 9)).await.expect("saved");
    }

    #[test]
    fn sec_4_only_names_that_we_give_are_ours() {
        let hash = "-".repeat(43);
        for (rest, expected) in [
            ("", true),
            ("-12-0.part", true),
            ("-notes.part", false),
            ("-12-0-1.part", false),
            ("-12-.part", false),
            ("-12-0", false),
            (".txt", false),
        ] {
            assert_eq!(is_ours(&format!("{hash}{rest}")), expected, "{rest}");
        }
        assert!(!is_ours("notes.txt"));
    }
}
