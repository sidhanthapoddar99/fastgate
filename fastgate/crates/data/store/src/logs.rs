//! The managed log area and the retention lock shared by its writers.

mod stamp;
pub mod started;

pub use stamp::{wrote, wrote_folder};

use crate::PROJECT_ID_FILE;
use fastgate_base::fs::{file, flock, regular};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const LOCK: &str = ".retention-lock";
/// How long a log stays at most. [`clear`] takes one earlier when a person set so.
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_RETAINED: u64 = 256 * 1024 * 1024;
/// How much of a long text is kept from its start, and from its end, where the summary and the
/// notes about the run stand.
const HEAD: usize = 3 * 1024 * 1024;
const TAIL: usize = 1024 * 1024;
const TRUNCATED: &[u8] = b"\n[fastgate log truncated]\n";

/// Resolve a caller-chosen destination and reject traversal and redirected ancestors.
pub fn destination(root: &Path, path: &Path, directory: bool) -> io::Result<PathBuf> {
    let refused = || {
        io::Error::other(format!(
            "log path {} must be a plain path beneath {}",
            path.display(),
            root.display(),
        ))
    };
    let path = std::path::absolute(path)?;
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(refused());
    }
    let relative = match path.strip_prefix(root) {
        Ok(relative) => relative,
        Err(_) => {
            // Home canonicalizes its root. Accept alternate spellings of that same home, such
            // as a Windows drive path without a verbatim prefix or macOS /var.
            let original = path
                .ancestors()
                .skip(usize::from(!directory))
                .find(|candidate| {
                    regular::open_plain_dir(candidate).is_ok()
                        && candidate
                            .canonicalize()
                            .is_ok_and(|resolved| resolved == root)
                })
                .ok_or_else(refused)?;
            path.strip_prefix(original).map_err(|_| refused())?
        }
    };
    let mut parent = root.to_owned();
    private_dir(&parent).map_err(|_| refused())?;
    let mut components = relative.components().peekable();
    if components.peek().is_none() && !directory {
        return Err(refused());
    }
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(refused());
        };
        if name == LOCK || name == stamp::NAME || name == PROJECT_ID_FILE {
            return Err(refused());
        }
        parent.push(name);
        let existing = if components.peek().is_some() || directory {
            private_dir(&parent)
        } else {
            fs::symlink_metadata(&parent).and_then(|metadata| {
                if metadata.is_file() && !file::is_link(&metadata) {
                    Ok(())
                } else {
                    Err(refused())
                }
            })
        };
        if let Err(error) = existing
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(refused());
        }
    }
    Ok(root.join(relative))
}

fn private_dir(path: &Path) -> io::Result<()> {
    let metadata = regular::open_plain_dir(path)?.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner = path
            .parent()
            .ok_or_else(|| io::Error::other("missing log directory parent"))?;
        if metadata.uid() != fs::metadata(owner)?.uid() || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "log directory is writable by another user",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;
    Ok(())
}

/// Hold while publishing a log or its report. A sweep starts only when all writers are idle.
#[derive(Debug)]
pub struct Activity {
    root: PathBuf,
    lock: File,
}

impl Activity {
    pub fn start(root: &Path) -> io::Result<Self> {
        private_dir(root)?;
        let lock =
            flock::open_private_lock(&root.join(LOCK), "log retention lock is not a plain file")?;
        lock.lock_shared()?;
        Ok(Self {
            root: root.to_owned(),
            lock,
        })
    }
}

impl Drop for Activity {
    /// The last writer to end prunes the area, unless a prune ran within the hour and what was
    /// written since stays under the threshold the stamp keeps.
    fn drop(&mut self) {
        let counted = stamp::add(&self.root, stamp::take_written()).is_ok();
        if self.lock.unlock().is_ok() && self.lock.try_lock().is_ok() {
            let now = SystemTime::now();
            if (!counted || stamp::due(&self.root, now))
                && prune(&self.root, now, (MAX_AGE, MAX_RETAINED), None).is_ok()
            {
                let _ = stamp::restart(&self.root, now);
            }
            // A child that starts in this moment has the open file too, as in `clear`.
            let _ = self.lock.unlock();
        }
    }
}

/// Fresh files keep log creation from writing through an existing link or hardlink.
pub fn new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// What a clean-up of the logs did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cleared {
    pub bytes: u64,
    /// Whether the time was over before all went that has to go.
    pub unfinished: bool,
}

/// Removes the logs and reports in the log area `root` that are older than `keep`, the oldest first,
/// until the time is up. While a run writes there, nothing goes and all of it waits for another day.
pub fn clear(root: &Path, keep: Duration, until: Instant) -> io::Result<Cleared> {
    if !root.is_dir() {
        return Ok(Cleared::default());
    }
    private_dir(root)?;
    let lock =
        flock::open_private_lock(&root.join(LOCK), "log retention lock is not a plain file")?;
    match lock.try_lock() {
        Ok(()) => {
            let cleared = prune(root, SystemTime::now(), (keep, u64::MAX), Some(until));
            // A child that starts in this moment has the open file too, so closing it here is not
            // enough: the lock would hold until the child's program runs.
            lock.unlock()?;
            cleared
        }
        Err(TryLockError::WouldBlock) => Ok(Cleared::default()),
        Err(TryLockError::Error(why)) => Err(why),
    }
}

/// The bytes of the logs and reports below `folder` that are older than `keep`.
pub fn older(folder: &Path, keep: Duration) -> io::Result<u64> {
    let (files, now) = (listed(folder)?.files, SystemTime::now());
    let old = files.iter().filter(|(at, ..)| is_older(*at, now, keep));
    Ok(old.map(|(.., len)| len).sum())
}

fn is_older(at: SystemTime, now: SystemTime, keep: Duration) -> bool {
    now.duration_since(at).is_ok_and(|age| age >= keep)
}

/// What lies in a log area: its folders, the outer ones first, and each file with its last change and
/// its size.
struct Listed {
    folders: Vec<PathBuf>,
    files: Vec<(SystemTime, PathBuf, u64)>,
}

fn listed(root: &Path) -> io::Result<Listed> {
    let mut folders = vec![root.to_path_buf()];
    let mut visited = Vec::new();
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        if private_dir(&folder).is_err() {
            continue;
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == LOCK || name == stamp::NAME || name == PROJECT_ID_FILE {
                continue;
            }
            let metadata = entry.metadata()?;
            if file::is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                folders.push(entry.path());
            } else if metadata.is_file() {
                files.push((metadata.modified()?, entry.path(), metadata.len()));
            }
        }
        if folder != root {
            visited.push(folder);
        }
    }
    Ok(Listed {
        folders: visited,
        files,
    })
}

/// Removes the files that are older than `keep`, and the oldest of the others while they take more
/// than `max` bytes, until the time is up.
fn prune(
    root: &Path,
    now: SystemTime,
    (keep, max): (Duration, u64),
    until: Option<Instant>,
) -> io::Result<Cleared> {
    let Listed { folders, mut files } = listed(root)?;
    files.sort_unstable();
    let mut total = files
        .iter()
        .fold(0u64, |size, (_, _, len)| size.saturating_add(*len));
    let mut cleared = Cleared::default();
    for (changed, path, len) in files {
        if !is_older(changed, now, keep) && total <= max {
            break;
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            cleared.unfinished = true;
            return Ok(cleared);
        }
        if fs::remove_file(path).is_ok() {
            total -= len;
            cleared.bytes += len;
        }
    }
    for folder in folders.into_iter().rev() {
        let _ = fs::remove_dir(folder);
    }
    Ok(cleared)
}

/// Bound retained text while continuing to drain the producer. The end of a text that is too long
/// is written when the log is published or dropped.
#[derive(Debug)]
pub struct TextLog {
    file: File,
    remaining: usize,
    tail: VecDeque<u8>,
    tail_limit: usize,
    staging: Option<tempfile::NamedTempFile>,
}

impl TextLog {
    pub fn new(file: File) -> Self {
        Self {
            file,
            remaining: HEAD,
            tail: VecDeque::new(),
            tail_limit: TAIL,
            staging: None,
        }
    }

    /// Writes the end that was held back, from its first whole line.
    fn finish(&mut self) -> io::Result<()> {
        let mut tail = std::mem::take(&mut self.tail);
        let tail = tail.make_contiguous();
        let from = if tail.len() < self.tail_limit {
            0
        } else {
            tail.iter()
                .position(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1)
        };
        self.put(&tail[from..])
    }

    /// Writes `bytes` and counts them as written into the log area.
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer().write_all(bytes)?;
        wrote(bytes.len() as u64);
        Ok(())
    }

    pub fn stage(&mut self, directory: &Path) -> io::Result<()> {
        self.staging = Some(tempfile::NamedTempFile::new_in(directory)?);
        Ok(())
    }

    pub fn publish(&mut self) -> io::Result<()> {
        use std::io::Seek;
        self.finish()?;
        if let Some(staging) = self.staging.as_mut() {
            self.file.set_len(0)?;
            self.file.rewind()?;
            staging.as_file_mut().rewind()?;
            io::copy(staging.as_file_mut(), &mut self.file)?;
            self.staging = None;
        }
        Ok(())
    }

    fn writer(&mut self) -> &mut File {
        self.staging
            .as_mut()
            .map_or(&mut self.file, tempfile::NamedTempFile::as_file_mut)
    }
}

impl Drop for TextLog {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl Write for TextLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut rest = bytes;
        if self.remaining > 0 {
            let payload = self.remaining.saturating_sub(TRUNCATED.len());
            let mut take = bytes.len().min(payload);
            while take > 0 && bytes.get(take).is_some_and(|byte| byte & 0xc0 == 0x80) {
                take -= 1;
            }
            self.put(&bytes[..take])?;
            self.remaining -= take;
            rest = &bytes[take..];
            if !rest.is_empty() {
                self.put(TRUNCATED)?;
                self.remaining = 0;
            }
        }
        self.tail
            .extend(&rest[rest.len().saturating_sub(self.tail_limit)..]);
        let over = self.tail.len().saturating_sub(self.tail_limit);
        self.tail.drain(..over);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a log that keeps 6 bytes of the start and `tail` of the end holds after `writes`.
    fn kept(tail: usize, staged: bool, writes: &[&str]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.log");
        let mut log = TextLog::new(new_file(&path).unwrap());
        (log.remaining, log.tail_limit) = (TRUNCATED.len() + 6, tail);
        if staged {
            log.stage(dir.path()).unwrap();
        }
        for text in writes {
            log.write_all(text.as_bytes()).unwrap();
        }
        if staged {
            log.publish().unwrap();
            log.write_all(b"after\n").unwrap();
        }
        drop(log);
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_long_log_keeps_its_start_and_its_last_whole_lines() {
        let cut = std::str::from_utf8(TRUNCATED).unwrap();
        assert_eq!(kept(99, false, &["1234"]), "1234", "a short log is whole");
        assert_eq!(
            kept(99, false, &["1234文x\n", "more\n"]),
            format!("1234{cut}文x\nmore\n"),
            "nothing is lost while the end has room"
        );
        let long = ["123456 one\n", "two\n", "three\n", "the end\n"];
        assert_eq!(
            kept(12, false, &long),
            format!("123456{cut}the end\n"),
            "the line that was cut goes with what was left out"
        );
        assert_eq!(
            kept(12, true, &long),
            format!("123456{cut}the end\nafter\n"),
            "a staged log keeps the same, and what is written after it"
        );
    }

    #[test]
    fn retention_checks_age_and_size_and_waits_for_live_writers() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("logs");
        fs::create_dir(root).unwrap();
        let now = SystemTime::now();
        let keep = Duration::from_secs(24 * 60 * 60);
        let old = root.join("old.log");
        let earlier = root.join("earlier.log");
        let current = root.join("current.log");
        for (path, time) in [
            (&old, now - MAX_AGE - keep),
            (&earlier, now - keep / 2),
            (&current, now),
        ] {
            let mut file = new_file(path).unwrap();
            file.write_all(b"text").unwrap();
            file.set_modified(time).unwrap();
        }
        let first = Activity::start(root).unwrap();
        let last = Activity::start(root).unwrap();
        drop(first);
        assert!(old.exists());
        drop(last);
        assert!(!old.exists() && earlier.exists() && current.exists());
        prune(root, now, (keep, 4), None).unwrap();
        assert!(!earlier.exists() && current.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_person_can_have_logs_go_earlier_and_the_time_can_stop_that() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("logs");
        let day = Duration::from_secs(24 * 60 * 60);
        let soon = || Instant::now() + Duration::from_secs(60);
        let went = |bytes, unfinished| Cleared { bytes, unfinished };
        assert_eq!(clear(root, day, soon()).unwrap(), went(0, false));
        let run = root.join("project/run");
        fs::create_dir_all(&run).unwrap();
        for folder in [root, &root.join("project"), &run] {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
            fs::set_permissions(folder, mode).unwrap();
        }
        for (name, days) in [("8.log", 8), ("7.log", 7), ("6.log", 6)] {
            let mut file = new_file(&run.join(name)).unwrap();
            file.write_all(b"text").unwrap();
            file.set_modified(SystemTime::now() - days * day).unwrap();
        }
        let left = || fs::read_dir(&run).map_or(0, Iterator::count);
        assert_eq!(older(&root.join("project"), 7 * day).unwrap(), 8);
        let no_time = clear(root, 7 * day, Instant::now()).unwrap();
        assert_eq!((no_time, left()), (went(0, true), 3));
        let writer = Activity::start(root).unwrap();
        clear(root, 7 * day, soon()).unwrap();
        assert_eq!(left(), 3, "a run writes there");
        drop(writer);
        assert_eq!(clear(root, 7 * day, soon()).unwrap(), went(8, false));
        assert!(left() == 1 && run.join("6.log").exists());
        assert_eq!(clear(root, day, soon()).unwrap(), went(4, false));
        assert!(!run.exists() && root.exists(), "an empty folder goes too");
    }

    /// A child has its parent's open files until its own program runs. The lock must not wait for that.
    #[cfg(unix)]
    #[test]
    fn a_writer_that_ended_holds_no_lock_while_programs_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("logs");
        fs::create_dir(root).unwrap();
        let ended = std::sync::atomic::AtomicBool::new(false);
        let held = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !ended.load(std::sync::atomic::Ordering::Relaxed) {
                        std::process::Command::new("true").status().unwrap();
                    }
                });
            }
            let held = (0..500).filter(|_| {
                drop(Activity::start(root).unwrap());
                let lock = flock::open_private_lock(&root.join(LOCK), "not plain").unwrap();
                let free = lock.try_lock().is_ok();
                lock.unlock().unwrap();
                !free
            });
            let held = held.count();
            ended.store(true, std::sync::atomic::Ordering::Relaxed);
            held
        });
        assert_eq!(held, 0, "of 500 writers");
    }

    /// Starts and ends one writer on `root`, after `wrote` bytes were added to the stamp.
    fn one_writer(root: &Path, wrote: u64) {
        let writer = Activity::start(root).unwrap();
        stamp::add(root, wrote).unwrap();
        drop(writer);
    }

    #[test]
    fn a_writer_after_a_recent_prune_skips_the_walk_unless_much_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("logs");
        fs::create_dir(root).unwrap();
        let old = |name: &str| {
            let path = root.join(name);
            let file = new_file(&path).unwrap();
            file.set_modified(SystemTime::now() - MAX_AGE - MAX_AGE)
                .unwrap();
            path
        };
        let first = old("first.log");
        one_writer(root, 0);
        assert!(!first.exists(), "no stamp yet, so the first writer prunes");
        let second = old("second.log");
        one_writer(root, stamp::THRESHOLD / 2);
        assert!(
            second.exists(),
            "a prune ran just now and little was written"
        );
        one_writer(root, stamp::THRESHOLD / 2);
        assert!(
            !second.exists(),
            "what writers added since reached the threshold"
        );
        let third = old("third.log");
        one_writer(root, 0);
        assert!(third.exists(), "the prune restarted the count");
        let hour_ago = SystemTime::now() - stamp::INTERVAL;
        stamp::restart(root, hour_ago).unwrap();
        one_writer(root, 0);
        assert!(!third.exists(), "the stamp is an hour old");
    }

    #[test]
    fn the_stamp_is_neither_pruned_nor_a_log_destination() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("logs");
        fs::create_dir(root).unwrap();
        one_writer(root, 1);
        assert!(root.join(stamp::NAME).exists());
        prune(root, SystemTime::now(), (Duration::ZERO, 0), None).unwrap();
        assert!(root.join(stamp::NAME).exists());
        assert!(destination(root, &root.join(stamp::NAME), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn redirected_and_parent_destinations_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("logs");
        let outside = dir.path().join("outside");
        fs::create_dir(&inside).unwrap();
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, inside.join("elsewhere")).unwrap();
        let outer_file = outside.join("keep");
        fs::write(&outer_file, "outside").unwrap();
        assert!(destination(&inside, &inside.join("elsewhere/keep"), false).is_err());
        assert!(destination(&inside, &inside.join("../outside/keep"), false).is_err());
        prune(&inside, SystemTime::now(), (Duration::ZERO, 0), None).unwrap();
        assert!(outer_file.exists());
        let alias = dir.path().join("home-alias");
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        assert_eq!(
            destination(&inside, &alias.join("logs/new.log"), false).unwrap(),
            inside.join("new.log")
        );
    }
}
