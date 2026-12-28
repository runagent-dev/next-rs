//! The cache tags that the app revalidated, on disk (CAC-3). `next start` has them only in memory
//! (`tags-manifest.external.ts`), so what the app revalidated right before a restart comes back old there.
//!
//! One line of JSON for each, the newest last. The file is in the folder of the build: the next build has
//! none, because it makes its pages new.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use next_rs_protocol::control::Tag;
use serde::{Deserialize, Serialize};

/// More lines than this for each tag, and the file is written again without the old ones.
const MOST_LINES: usize = 4;
/// Below this many lines, nobody minds the old ones.
const FEW_LINES: usize = 1000;

/// A tag, and when the app revalidated it. The times in the tag do not say it: `expired` can be in the future.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// Milliseconds since 1970, by the clock of the server where it happened.
    #[serde(default)]
    pub at: f64,
    #[serde(flatten)]
    pub tag: Tag,
}

impl Change {
    #[must_use]
    pub fn now(tag: Tag) -> Self {
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let at = time.unwrap_or_default().as_secs_f64() * 1000.0;
        Self { at, tag }
    }
}

pub struct File {
    path: PathBuf,
    lines: usize,
}

impl File {
    /// Opens the file of a build, and gives what is in it: each tag once, in the order of the last changes.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder cannot be made or leads out of the build, or the file cannot be read.
    pub fn open(build: &Path) -> io::Result<(Self, Vec<Change>)> {
        let folder = build.join("cache");
        fs::create_dir_all(&folder)?;
        // Two apps could share it through a link.
        if !folder.canonicalize()?.starts_with(build.canonicalize()?) {
            return Err(io::Error::other(format!(
                "{} leads out of the build",
                folder.display()
            )));
        }
        let path = folder.join("revalidated");
        if fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_file()) {
            let shown = path.display();
            return Err(io::Error::other(format!("{shown} is not a file")));
        }
        let content = match fs::read(&path) {
            Ok(content) => content,
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e),
        };
        let mut last = HashMap::new();
        let mut lines = 0;
        for line in content.split(|byte| *byte == b'\n') {
            // The end of one can be missing: the machine lost its power.
            if let Ok(change) = serde_json::from_slice::<Change>(line) {
                lines += 1;
                last.insert(change.tag.tag.clone(), (lines, change));
            }
        }
        let mut last: Vec<_> = last.into_values().collect();
        last.sort_unstable_by_key(|(line, _)| *line);
        let tags: Vec<Change> = last.into_iter().map(|(_, change)| change).collect();
        let mut file = Self { path, lines };
        if tags.len() < lines || !(content.is_empty() || content.ends_with(b"\n")) {
            file.rewrite(tags.iter())?;
        }
        Ok((file, tags))
    }

    /// Adds a tag. The caller has `all` of them, with this one, for when the file has too many old lines.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be written.
    pub fn add<'a>(
        &mut self,
        change: &Change,
        all: impl ExactSizeIterator<Item = &'a Change>,
    ) -> io::Result<()> {
        if self.lines >= FEW_LINES.max(all.len() * MOST_LINES) {
            return self.rewrite(all);
        }
        // In one write, at the end: a server that takes over can add its own at the same time.
        let mut line = serde_json::to_vec(change)?;
        line.push(b'\n');
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        options.open(&self.path)?.write_all(&line)?;
        self.lines += 1;
        Ok(())
    }

    /// Whoever reads meanwhile gets the old file or the new one, never a part.
    fn rewrite<'a>(&mut self, tags: impl Iterator<Item = &'a Change>) -> io::Result<()> {
        let mut text = vec![];
        self.lines = 0;
        for tag in tags {
            serde_json::to_writer(&mut text, tag)?;
            text.push(b'\n');
            self.lines += 1;
        }
        let folder = self.path.parent().unwrap_or(Path::new("."));
        let mut new = tempfile::NamedTempFile::new_in(folder)?;
        new.write_all(&text)?;
        new.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, expired: f64) -> Change {
        let tag = Tag {
            tag: name.to_owned(),
            stale: None,
            expired: Some(expired),
        };
        // Not in the lines of an older server.
        Change { at: 0.0, tag }
    }

    #[test]
    fn cac_3_the_last_change_of_each_tag_stays() {
        let build = tempfile::tempdir().expect("a folder");
        let (mut file, tags) = File::open(build.path()).expect("opens");
        assert_eq!(tags, vec![]);
        let mut changes = [tag("a", 1.0), tag("b\n", 2.0), tag("a", 3.0)];
        changes[2].at = 2.5;
        for change in &changes {
            file.add(change, changes.iter()).expect("writes");
        }
        let (_, tags) = File::open(build.path()).expect("opens");
        assert_eq!(tags, changes[1..]);
    }

    #[test]
    fn sec_4_does_not_write_through_a_link() {
        let (build, other) = (tempfile::tempdir(), tempfile::NamedTempFile::new());
        let (build, other) = (build.expect("a folder"), other.expect("a file"));
        fs::create_dir(build.path().join("cache")).expect("a folder");
        let link = build.path().join("cache/revalidated");
        std::os::unix::fs::symlink(other.path(), link).expect("links");
        assert!(File::open(build.path()).is_err());
    }

    #[test]
    fn cac_3_a_line_without_its_end_does_not_spoil_the_next_one() {
        let build = tempfile::tempdir().expect("a folder");
        let path = build.path().join("cache/revalidated");
        fs::create_dir(build.path().join("cache")).expect("a folder");
        fs::write(&path, "{\"tag\":\"a\",\"expired\":1.0}\n{\"tag\":\"b").expect("writes");
        let (mut file, tags) = File::open(build.path()).expect("opens");
        assert_eq!(tags, vec![tag("a", 1.0)]);
        file.add(&tag("c", 2.0), [].iter()).expect("writes");
        let (_, tags) = File::open(build.path()).expect("opens");
        assert_eq!(tags, vec![tag("a", 1.0), tag("c", 2.0)]);
    }

    #[test]
    fn cac_3_the_file_does_not_grow_with_each_change_of_the_same_tag() {
        let build = tempfile::tempdir().expect("a folder");
        let (mut file, _) = File::open(build.path()).expect("opens");
        for time in 0..5000 {
            let tag = tag("a", f64::from(time));
            file.add(&tag, [&tag].into_iter()).expect("writes");
        }
        let content = fs::read(&file.path).expect("the file");
        assert!(content.split(|b| *b == b'\n').count() <= FEW_LINES + 1);
        let (_, tags) = File::open(build.path()).expect("opens");
        assert_eq!(tags, vec![tag("a", 4999.0)]);
    }

    #[test]
    fn cac_3_app_1_a_folder_outside_the_build_is_not_used() {
        let (build, other) = (tempfile::tempdir(), tempfile::tempdir());
        let (build, other) = (build.expect("a folder"), other.expect("a folder"));
        std::os::unix::fs::symlink(other.path(), build.path().join("cache")).expect("a link");
        assert!(File::open(build.path()).is_err());
    }
}
