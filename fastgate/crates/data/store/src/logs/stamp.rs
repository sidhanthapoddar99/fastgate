//! When the log area was last pruned, and how much was written into it since, so that a run which
//! ends soon after a prune and wrote little leaves the walk to a later run.
//!
//! The stamp's first line is `pruned <seconds since the Unix epoch>`; each later line is
//! `wrote <bytes>`, added by a writer that ends while it still holds the retention lock shared.
//! Only the holder of the lock alone rewrites the stamp, after its prune, so no line is lost. A
//! stamp that is missing, unreadable or malformed, or that names a time ahead of the clock, calls
//! for a prune, because the area's size is then not known to be within bounds.
//!
//! The bound this keeps: between prunes the area grows by less than [`THRESHOLD`] over the size
//! cap, plus the few small index files written after their run's folder was measured, and a file
//! past its age stays at most [`INTERVAL`] longer. What one process wrote counts from [`wrote`],
//! which every text log and every run report calls, and from [`wrote_folder`], which a run calls
//! on its own folder at its end, for what its targets, tools and workers left there. A step log
//! is in that folder too, so it counts twice: the threshold comes sooner, never later.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) const NAME: &str = ".retention-stamp";
/// How long a prune holds while little was written.
pub(super) const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How much may be written between prunes before the next writer to end prunes anyway: one
/// sixteenth of the 256 MiB cap, so the area stays within 272 MiB. A typical run writes a few
/// kilobytes to a few megabytes of logs, so most runs inside the hour skip the walk, and a run
/// that fills four logs to their 4 MiB bound prunes at once.
pub(super) const THRESHOLD: u64 = 16 * 1024 * 1024;
/// The longest stamp read. Each line is under 30 bytes, so this holds thousands of runs.
const MAX_STAMP: u64 = 64 * 1024;

/// Bytes this process wrote into the log area and has not yet added to the stamp.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// Counts `bytes` written into the log area by this process.
pub fn wrote(bytes: u64) {
    WRITTEN.fetch_add(bytes, Ordering::Relaxed);
}

/// Counts every file below `dir` as written, for a folder that other processes and tools wrote
/// into too. A folder that cannot be read in full counts as the whole threshold, so the next
/// writer to end prunes.
pub fn wrote_folder(dir: &Path) {
    wrote(size_below(dir).unwrap_or(THRESHOLD));
}

/// The bytes of the files below `dir`, links not followed.
fn size_below(dir: &Path) -> io::Result<u64> {
    let mut folders = vec![dir.to_path_buf()];
    let mut total = 0u64;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                folders.push(entry.path());
            } else {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Ok(total)
}

/// What this process wrote since the last call, which the caller must [`add`] to the stamp.
pub(super) fn take_written() -> u64 {
    WRITTEN.swap(0, Ordering::Relaxed)
}

/// Adds `bytes` written to the stamp. Call it while holding the retention lock shared. An error
/// means the count was not kept, so the caller must prune.
pub(super) fn add(root: &Path, bytes: u64) -> io::Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    let mut stamp = open(root, OpenOptions::new().append(true).create(true))?;
    // One write per line, so lines that writers add at once never interleave.
    stamp.write_all(format!("wrote {bytes}\n").as_bytes())
}

/// Whether the area should be pruned now: the stamp is older than [`INTERVAL`], what was written
/// since reaches [`THRESHOLD`], or the stamp cannot be trusted.
pub(super) fn due(root: &Path, now: SystemTime) -> bool {
    let read = || -> io::Result<String> {
        let mut text = String::new();
        open(root, OpenOptions::new().read(true))?
            .take(MAX_STAMP + 1)
            .read_to_string(&mut text)?;
        Ok(text)
    };
    match read().ok().as_deref().and_then(parse) {
        Some((pruned, written)) => {
            let age = now.duration_since(pruned);
            !age.is_ok_and(|age| age < INTERVAL) || written >= THRESHOLD
        }
        None => true,
    }
}

/// Starts the stamp afresh after a prune at `now`. Call it while holding the retention lock alone.
pub(super) fn restart(root: &Path, now: SystemTime) -> io::Result<()> {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    open(root, &mut options)?.write_all(format!("pruned {seconds}\n").as_bytes())
}

/// The time of the last prune and the bytes written since, or `None` for a stamp that is not
/// whole.
fn parse(text: &str) -> Option<(SystemTime, u64)> {
    if text.len() as u64 > MAX_STAMP || !text.ends_with('\n') {
        return None;
    }
    let mut lines = text.lines();
    let seconds = lines.next()?.strip_prefix("pruned ")?.parse().ok()?;
    let pruned = UNIX_EPOCH.checked_add(Duration::from_secs(seconds))?;
    let mut written = 0u64;
    for line in lines {
        let bytes: u64 = line.strip_prefix("wrote ")?.parse().ok()?;
        written = written.saturating_add(bytes);
    }
    Some((pruned, written))
}

/// The stamp beside the retention lock, opened without following a link.
fn open(root: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A FIFO in its place must not hold the writer.
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(options, 0x0020_0000);
    let file = options.open(root.join(NAME))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || fastgate_base::fs::file::is_link(&metadata) {
        return Err(io::Error::other(
            "the log retention stamp is not a plain file",
        ));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_holds_for_an_interval_while_little_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = SystemTime::now();
        assert!(due(root, now), "no stamp yet");
        restart(root, now).unwrap();
        assert!(!due(root, now));
        assert!(!due(root, now + INTERVAL - Duration::from_secs(1)));
        assert!(due(root, now + INTERVAL), "an hour later");
        assert!(
            due(root, now - Duration::from_secs(60)),
            "a stamp ahead of the clock"
        );
        std::fs::write(root.join(NAME), "pruned x\n").unwrap();
        assert!(due(root, now), "a malformed stamp");
    }

    #[test]
    fn what_writers_add_up_to_reaches_the_threshold() {
        let lines = |counts: &[u64]| {
            let mut text = "pruned 100\n".to_owned();
            for bytes in counts {
                text.push_str(&format!("wrote {bytes}\n"));
            }
            text
        };
        let at = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(parse(&lines(&[1, 2])), Some((at, 3)));
        assert_eq!(parse(&lines(&[THRESHOLD - 1])), Some((at, THRESHOLD - 1)));
        assert_eq!(parse("pruned 100\nwrote 1"), None, "a torn line");
        assert_eq!(parse("wrote 1\n"), None, "no prune time");
    }

    #[test]
    fn a_folder_counts_every_file_below_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("job-1/part")).unwrap();
        std::fs::write(dir.path().join("why.json"), "12345").unwrap();
        std::fs::write(dir.path().join("job-1/part/go.log"), "123").unwrap();
        assert_eq!(size_below(dir.path()).unwrap(), 8);
        assert!(size_below(&dir.path().join("gone")).is_err());
    }
}
