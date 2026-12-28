//! Keeps the pages and values that the workers wrote below a limit on disk (CAC-6). Next.js has no such limit, so
//! this does nothing until the config asks for it.
//!
//! What the build made is not counted and stays: the server sends those files itself, and the app may have no
//! other way to make them.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use next_rs_supervisor::{Supervisor, log};
use tokio::task::spawn_blocking;
use tokio::time::sleep;

const LOOK: Duration = Duration::from_secs(5);
/// A look at many files takes this part of the time at most.
const SHARE: u32 = 50;
/// How long an empty folder stays.
const UNUSED: Duration = Duration::from_secs(60);
const BLOCK: u64 = 4096;
const PAGES: &str = "server/route-cache";
const VALUES: &str = "cache/fetch-cache";

/// The folders where the workers of one app write (`getFilePath` in
/// `server/lib/incremental-cache/file-system-cache.ts`).
pub struct Folders {
    pub supervisor: Arc<Supervisor>,
    /// `.next` in the build.
    pub dist: PathBuf,
    /// The files of the build that are in the manifest. Without its pages the server would not start again.
    pub made: Vec<PathBuf>,
}

/// One page or value: the files that belong together.
#[derive(Default)]
struct Entry {
    size: u64,
    /// Of the last write.
    time: Option<SystemTime>,
    files: Vec<PathBuf>,
}

/// Which page a file of `route-cache` belongs to: its path without the ending. The segments of a page have a folder.
fn page_of(file: &Path) -> PathBuf {
    for folder in file.ancestors().skip(1) {
        if folder.extension().is_some_and(|end| end == "segments") {
            return folder.with_extension("");
        }
    }
    match file.extension().and_then(|end| end.to_str()) {
        Some("html" | "rsc" | "json" | "body" | "meta") => file.with_extension(""),
        _ => file.to_owned(),
    }
}

/// What a file or a folder takes on most disks, which give whole blocks.
fn size_of(meta: &fs::Metadata) -> u64 {
    meta.len().max(1).div_ceil(BLOCK) * BLOCK
}

/// Deletes the folders of pages that are gone. Each page has one or more, so without this they fill the disk too.
fn remove_empty(dist: &Path) {
    let folder = dist.join(PAGES);
    if !is_inside(dist, &folder) {
        return;
    }
    let (mut folders, mut found) = (vec![folder], vec![]);
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Not through links.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(entry.path());
                found.push(entry.path());
            }
        }
    }
    // From the inside to the outside. Each look leaves the folder around a folder that it just removed.
    for folder in found.iter().rev() {
        let changed = fs::metadata(folder).and_then(|meta| meta.modified()).ok();
        // Next.js makes a folder first and then writes into it.
        if changed
            .and_then(|changed| changed.elapsed().ok())
            .is_some_and(|age| age > UNUSED)
        {
            // An error means that something is in it. Then it stays.
            let _ = fs::remove_dir(folder);
        }
    }
}

/// The files in a folder of `dist`. None when a link leads out of it: they can belong to somebody else.
fn files_in(dist: &Path, folder: &str) -> Vec<(PathBuf, fs::Metadata)> {
    let folder = dist.join(folder);
    if !is_inside(dist, &folder) {
        return vec![];
    }
    let (mut folders, mut files) = (vec![folder], vec![]);
    while let Some(folder) = folders.pop() {
        // Missing until a worker writes something.
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Not through links: what is there can belong to somebody else.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.is_file() {
                files.push((entry.path(), meta));
            }
        }
    }
    files
}

fn is_inside(dist: &Path, folder: &Path) -> bool {
    match (dist.canonicalize(), folder.canonicalize()) {
        (Ok(dist), Ok(folder)) => folder.starts_with(dist),
        // Nothing is there yet.
        _ => true,
    }
}

/// The pages that the build made. When a worker writes one, it notes the time (`routeCacheLastModified`), so an
/// earlier run of the server can have changed those of the manifest.
fn made_by_build(dist: &Path, sent: &[PathBuf]) -> HashSet<PathBuf> {
    let sent = sent.iter().map(|file| page_of(file));
    let files = files_in(dist, PAGES).into_iter();
    let metas = files.filter(|(path, _)| path.extension().is_some_and(|end| end == "meta"));
    metas
        .filter(|(path, _)| {
            let text = fs::read_to_string(path);
            // It is empty when a worker did not get the page done.
            text.is_ok_and(|text| !text.is_empty() && !text.contains("\"routeCacheLastModified\""))
        })
        .map(|(path, _)| page_of(&path))
        .chain(sent)
        .collect()
}

/// Deletes the oldest entries, so that the rest fits.
fn clean(dists: &[PathBuf], made: &HashSet<PathBuf>, limit: u64) {
    let mut entries: HashMap<PathBuf, Entry> = HashMap::new();
    for dist in dists {
        let pages = files_in(dist, PAGES).into_iter();
        let pages = pages.map(|(path, meta)| (page_of(&path), path, meta));
        let values = files_in(dist, VALUES).into_iter();
        let values = values.map(|(path, meta)| (path.clone(), path, meta));
        for (name, path, meta) in pages
            .chain(values)
            .filter(|(name, ..)| !made.contains(name))
        {
            let entry = entries.entry(name).or_default();
            entry.size += size_of(&meta);
            entry.time = entry.time.max(meta.modified().ok());
            entry.files.push(path);
        }
    }
    let mut total: u64 = entries.values().map(|entry| entry.size).sum();
    if total <= limit {
        return;
    }
    let mut entries: Vec<_> = entries.into_values().collect();
    entries.sort_by_key(|entry| entry.time);
    for mut entry in entries {
        // A little more, or the next write is too much again.
        if total <= limit / 10 * 9 {
            return;
        }
        // Without its first file, Next.js sees no page, and never a part of one.
        entry.files.sort_by_key(|file| {
            let end = file.extension().and_then(|end| end.to_str());
            !matches!(end, Some("html" | "body"))
        });
        for file in entry.files {
            if let Err(e) = fs::remove_file(&file) {
                let file = file.display();
                log::error(format_args!("the cache keeps {file}: {e}"));
            }
        }
        total -= entry.size;
    }
}

/// Watches the folders of all apps, which have one limit together.
pub async fn watch(apps: Vec<Folders>, limit: u64) {
    let dists: Arc<[PathBuf]> = apps.iter().map(|app| app.dist.clone()).collect();
    for folder in dists.iter().flat_map(|dist| {
        let folders = [PAGES, VALUES].map(|folder| dist.join(folder));
        folders
            .into_iter()
            .filter(|folder| !is_inside(dist, folder))
    }) {
        let folder = folder.display();
        log::error(format_args!(
            "{folder} leads out of the build, so the limit of the cache does not count it"
        ));
    }
    let all: Vec<_> = apps
        .iter()
        .map(|app| (app.dist.clone(), app.made.clone()))
        .collect();
    let made = spawn_blocking(move || {
        let made = all
            .iter()
            .flat_map(|(dist, sent)| made_by_build(dist, sent));
        made.collect()
    });
    // An error is a panic, which has printed itself.
    let Ok(made) = made.await else { return };
    let made = Arc::new(made);
    let mut is_first = true;
    let mut last_starts = 0;
    let mut pause = LOOK;
    loop {
        // Only a worker writes. The last look at one is after its end.
        let was_running = apps.iter().any(|app| app.supervisor.is_awake());
        // One can start and end between two looks.
        let starts: u64 = apps.iter().map(|app| app.supervisor.starts()).sum();
        if was_running || is_first || starts != last_starts {
            let begin = Instant::now();
            let (dists, made) = (Arc::clone(&dists), Arc::clone(&made));
            let look = move || {
                clean(&dists, &made, limit);
                dists.iter().for_each(|dist| remove_empty(dist));
            };
            if spawn_blocking(look).await.is_err() {
                return;
            }
            pause = LOOK.max(begin.elapsed() * SHARE);
        }
        (is_first, last_starts) = (was_running, starts);
        sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worker empties the `.meta` file while it writes a page, and it can end before the page is complete.
    #[test]
    fn cac_6_a_page_that_is_not_complete_counts_and_goes() {
        let folder = tempfile::tempdir().expect("a folder");
        let dist = folder.path().to_owned();
        let pages = dist.join("server/route-cache/PAGES/0a/$");
        fs::create_dir_all(&pages).expect("makes");
        for (name, content) in [
            ("built.html", "b"),
            ("built.meta", "{}"),
            // The build made this one, and then a worker did not get it done.
            ("sent.html", "s"),
            ("sent.meta", ""),
            ("cut.html", "c"),
            ("cut.meta", ""),
        ] {
            fs::write(pages.join(name), content).expect("writes");
        }
        let made = made_by_build(&dist, &[pages.join("sent.html")]);
        clean(std::slice::from_ref(&dist), &made, 1);
        for (name, stays) in [("built", true), ("sent", true), ("cut", false)] {
            for end in ["html", "meta"] {
                assert_eq!(
                    pages.join(name).with_extension(end).exists(),
                    stays,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn cac_6_the_oldest_entries_go_as_a_whole_and_those_of_the_build_stay() {
        let folder = tempfile::tempdir().expect("a folder");
        let dist = folder.path().to_owned();
        let mut age = 100;
        let mut write = |name: &str, content: &str| {
            let path = dist.join(name);
            fs::create_dir_all(path.parent().expect("a folder")).expect("makes");
            fs::write(&path, content).expect("writes");
            age -= 1;
            let time = SystemTime::now() - Duration::from_secs(age);
            let file = fs::File::options().write(true).open(&path).expect("opens");
            file.set_modified(time).expect("a time");
        };
        let own = r#"{"routeCacheLastModified":1}"#;
        let pages = "server/route-cache/APP_PAGE/0a/$";
        write(&format!("{pages}/built.html"), &"b".repeat(5000));
        write(&format!("{pages}/built.meta"), "{}");
        write(&format!("{pages}/v1.0.html"), &"1".repeat(400));
        write(&format!("{pages}/v1.0.meta"), own);
        write(
            &format!("{pages}/v1.0.segments/_tree.segment.rsc"),
            &"1".repeat(400),
        );
        write("cache/fetch-cache/00ff", &"2".repeat(400));
        write(&format!("{pages}/new.body"), &"3".repeat(400));
        write(&format!("{pages}/new.meta"), own);
        // A page of the build that an earlier run made again.
        write(&format!("{pages}/again.html"), "a");
        write(&format!("{pages}/again.meta"), own);
        // Somebody else's.
        let other = tempfile::tempdir().expect("a folder");
        fs::write(other.path().join("00aa"), "x".repeat(5000)).expect("writes");
        let sent = [dist.join(format!("{pages}/again.html"))];
        let made = made_by_build(&dist, &sent);
        let left = || {
            let mut names: Vec<_> = files_in(&dist, "")
                .into_iter()
                .map(|(path, _)| path.file_name().expect("a name").to_owned())
                .collect();
            names.sort();
            names
        };
        let all = left();
        // Six files, each with a block of its own.
        clean(std::slice::from_ref(&dist), &made, 6 * BLOCK);
        assert_eq!(left(), all);
        clean(std::slice::from_ref(&dist), &made, 4 * BLOCK);
        assert_eq!(
            left(),
            [
                "00ff",
                "again.html",
                "again.meta",
                "built.html",
                "built.meta",
                "new.body",
                "new.meta"
            ]
        );
        clean(std::slice::from_ref(&dist), &made, 0);
        let own = ["again.html", "again.meta", "built.html", "built.meta"];
        assert_eq!(left(), own);
        fs::remove_dir(dist.join(VALUES)).expect("empty");
        std::os::unix::fs::symlink(other.path(), dist.join(VALUES)).expect("links");
        clean(std::slice::from_ref(&dist), &made, 0);
        assert!(other.path().join("00aa").exists());
    }

    #[test]
    fn cac_6_the_folders_of_pages_that_are_gone_go_too() {
        let folder = tempfile::tempdir().expect("a folder");
        let dist = folder.path().to_owned();
        let pages = dist.join(PAGES);
        let is_old = |name: &str| {
            let old = fs::File::open(pages.join(name)).expect("opens");
            let time = SystemTime::now() - UNUSED * 2;
            old.set_modified(time).expect("a time");
        };
        for name in ["old/a.segments/x", "used", "new"] {
            fs::create_dir_all(pages.join(name)).expect("makes");
        }
        fs::write(pages.join("used/a.html"), "a").expect("writes");
        let other = tempfile::tempdir().expect("a folder");
        fs::create_dir(other.path().join("empty")).expect("makes");
        std::os::unix::fs::symlink(other.path(), pages.join("link")).expect("links");
        // One at a time: a folder is new when something in it went.
        for name in ["old/a.segments/x", "old/a.segments", "old", "used"] {
            is_old(name);
            remove_empty(&dist);
        }
        let mut left: Vec<_> = fs::read_dir(&pages)
            .expect("reads")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["link", "new", "used"]);
        assert!(other.path().join("empty").exists());
    }
}
