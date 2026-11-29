//! Setting aside what dead runs left. Under the admission lock only files move: a dead lease goes to
//! `retired/`, its slice is written to `cleanup/` before that, and dead tickets go. Stopping slices
//! and pruning old files call `systemctl` and list folders, so they run after the lock is released,
//! where a stalled user manager or a week of retired runs delays nobody's admission. A cleanup that
//! fails stays in `cleanup/` and is tried again.

use super::entries::{is_json, remove};
use super::{Admission, Store, io};
use crate::model::{RunId, now_ms};
use crate::scope::Slice;
use rustix::fs::{AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// How often old files are pruned.
const PRUNE_EVERY_MS: u64 = 3_600_000;
/// How long a retired lease is kept, for `tree`.
const RETIRED_KEEP_MS: u64 = 7 * 24 * 3_600_000;
/// How long a hidden file a writer left behind is kept: far longer than any write takes.
const LEFTOVER_KEEP_MS: u64 = 3_600_000;

/// A slice to stop, `cleanup/<slice>.json`.
#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    slice: String,
    dir: PathBuf,
}

impl Store {
    /// Sets the dead entries aside. Only under the admission lock, so no entry being written is
    /// mistaken for a dead one.
    pub fn reclaim(&self, _: &Admission, dead: &[PathBuf]) -> fast_gate_diag::Result<()> {
        let leases = self.dir("leases");
        for path in dead {
            let lease = path.parent() == Some(leases.as_path()) && is_json(path);
            let Some(name) = path.file_name().filter(|_| lease) else {
                remove(path)?;
                continue;
            };
            let run = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| RunId::new(s).ok());
            // A lease is dead only when its launch record read, so one that cannot be read now
            // stays where it is, for the next admission to look at again.
            let Some(Ok(record)) = run.map(|r| self.launch_record(&r)) else {
                continue;
            };
            if let Some(record) = record
                && let (Some(slice), Some(dir)) = (record.slice, record.slice_dir)
            {
                self.pend(&Pending { slice, dir })?;
            }
            let to = self.dir("retired").join(name);
            std::fs::rename(path, &to).map_err(|e| io(path, "retired", &e))?;
            let launch = path.with_extension("run");
            if launch.exists() {
                let _ = std::fs::rename(&launch, to.with_extension("run"));
            }
            let _ = std::fs::File::options()
                .write(true)
                .open(&to)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        Ok(())
    }

    fn pend(&self, p: &Pending) -> fast_gate_diag::Result<()> {
        let path = self.dir("cleanup").join(format!("{}.json", p.slice));
        let bytes = serde_json::to_vec(p).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&path, bytes).map_err(|e| io(&path, "written", &e))
    }

    /// Stops the slices dead runs left, without waiting for systemd, and prunes old files once an
    /// hour. Never under the admission lock.
    pub fn cleanup(&self) {
        let dir = self.dir("cleanup");
        for path in super::entries::list(&dir).unwrap_or_default() {
            let pending = std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Pending>(&b).ok());
            let slice = pending.and_then(|p| Slice::from_dir(&p.dir).filter(|s| s.name == p.slice));
            match slice {
                Some(s) if s.stop_now() => {
                    let _ = std::fs::remove_file(&path);
                }
                Some(_) => {}
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        if self.prune_due() {
            self.prune();
        }
    }

    /// Whether an hour has passed since the last prune, and if so marks this one.
    fn prune_due(&self) -> bool {
        let stamp = self.root.join("pruned");
        let last = std::fs::metadata(&stamp)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        if now_ms().saturating_sub(last) < PRUNE_EVERY_MS {
            return false;
        }
        std::fs::write(&stamp, b"").is_ok()
    }

    /// Removes retired leases older than a week, and hidden files writers left behind.
    fn prune(&self) {
        for (dir, keep_json) in [
            ("retired", false),
            ("leases", true),
            ("tickets", true),
            ("holds", true),
            ("cancel", true),
            ("launch", false),
            ("output", false),
        ] {
            let _ = prune_dir(&self.dir(dir), keep_json);
        }
        let _ = prune_folders(&self.dir("peaks"));
    }
}

/// Prunes the hidden leftovers in each folder inside `dir`, such as one project's peaks, and
/// keeps every record.
fn prune_folders(dir: &Path) -> rustix::io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(dir, flags, Mode::empty())?;
    for entry in rustix::fs::Dir::read_from(&fd)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let name = std::ffi::OsStr::from_bytes(bytes);
        let _ = prune_dir(&dir.join(name), true);
    }
    Ok(())
}

/// Removes old files in `dir`, through a handle on the folder itself: the folder is opened without
/// following a link, and each file is looked at and removed relative to it, so a link planted
/// anywhere cannot point the prune outside the queue. With `keep_json`, only hidden leftovers go.
fn prune_dir(dir: &Path, keep_json: bool) -> rustix::io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(dir, flags, Mode::empty())?;
    let now = now_ms();
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(&fd)? {
        let entry = entry?;
        let name = entry.file_name().to_owned();
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        let hidden = bytes.starts_with(b".");
        let keep_ms = if hidden {
            LEFTOVER_KEEP_MS
        } else if keep_json {
            continue;
        } else {
            RETIRED_KEEP_MS
        };
        let stat = rustix::fs::statat(&fd, &name, AtFlags::SYMLINK_NOFOLLOW)?;
        let regular = rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file();
        let mtime_ms = (stat.st_mtime as u64).saturating_mul(1000);
        if regular && now.saturating_sub(mtime_ms) > keep_ms {
            names.push(name);
        }
    }
    for name in names {
        let _ = rustix::fs::unlinkat(&fd, &name, AtFlags::empty());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(path: &Path, ms: u64) {
        let when = std::time::SystemTime::now() - std::time::Duration::from_millis(ms);
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(when))
            .expect("aged");
    }

    #[test]
    fn the_prune_removes_old_files_only_and_never_through_a_link() {
        let dir = tempfile::tempdir().expect("temp");
        let retired = dir.path().join("retired");
        std::fs::create_dir(&retired).expect("dir");
        let old = retired.join("old.json");
        let young = retired.join("young.json");
        std::fs::write(&old, b"{}").expect("write");
        std::fs::write(&young, b"{}").expect("write");
        age(&old, RETIRED_KEEP_MS + 1_000);
        prune_dir(&retired, false).expect("prunes");
        assert!(!old.exists() && young.exists());

        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("dir");
        let precious = elsewhere.join("precious.json");
        std::fs::write(&precious, b"{}").expect("write");
        age(&precious, RETIRED_KEEP_MS + 1_000);
        let link = dir.path().join("linked");
        std::os::unix::fs::symlink(&elsewhere, &link).expect("link");
        assert!(
            prune_dir(&link, false).is_err(),
            "a linked folder is refused"
        );
        assert!(precious.exists());

        let tickets = dir.path().join("tickets");
        std::fs::create_dir(&tickets).expect("dir");
        let live = tickets.join("run.json");
        let leftover = tickets.join(".new-run");
        std::fs::write(&live, b"{}").expect("write");
        std::fs::write(&leftover, b"{}").expect("write");
        age(&live, RETIRED_KEEP_MS + 1_000);
        age(&leftover, LEFTOVER_KEEP_MS + 1_000);
        prune_dir(&tickets, true).expect("prunes");
        assert!(live.exists() && !leftover.exists());

        let project = dir.path().join("peaks").join("p");
        std::fs::create_dir_all(&project).expect("dir");
        let (record, unfinished) = (project.join("t.suite.json"), project.join(".new-1-2"));
        std::fs::write(&record, b"{}").expect("write");
        std::fs::write(&unfinished, b"{}").expect("write");
        age(&record, RETIRED_KEEP_MS + 1_000);
        age(&unfinished, LEFTOVER_KEEP_MS + 1_000);
        prune_folders(&dir.path().join("peaks")).expect("prunes");
        assert!(
            record.exists() && !unfinished.exists(),
            "an unfinished write is swept"
        );
    }
}
