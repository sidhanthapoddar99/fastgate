//! Whether this process, or one it runs inside, holds a file's exclusive lock.
//!
//! A run started by a script that took the checkout's lock, or by a target of a run that holds
//! it, would wait for a lock its own ancestor holds until that ancestor ends, and the ancestor
//! waits on it. The kernel lists the locks each open file holds in `/proc/<pid>/fdinfo/<fd>`, so
//! the answer comes from the lock itself, not from a variable a child could inherit by mistake.
//!
//! A descriptor names the lock's file when `stat` gives both the same device and inode. The
//! device a lock line prints is the file system's own, which on btrfs differs from the
//! subvolume's device that `stat` reports, so that field is never compared.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// How many processes to read, this one and its parents, before giving up on finding the holder.
const DEPTH: usize = 64;

/// True when this process, or a process above it, holds `lock` with an exclusive `flock`. A
/// script that takes the lock and then runs `exec fastgate` holds it in this very process.
pub(super) fn holds(lock: &Path) -> io::Result<bool> {
    let meta = std::fs::metadata(lock)?;
    let file = (meta.dev(), meta.ino());
    let mut pid = std::process::id();
    for _ in 0..DEPTH {
        if holds_in(pid, file) {
            return Ok(true);
        }
        pid = match parent(pid) {
            // Process 0 is the kernel, the parent of the first process.
            Ok(0) => return Ok(false),
            Ok(next) => next,
            // An ancestor that ended hands its children to another, so the chain stops here.
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(why) => return Err(why),
        };
    }
    Ok(false)
}

fn parent(pid: u32) -> io::Result<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // The name in parentheses may hold spaces or parentheses, so read after the last one.
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(1))
        .and_then(|ppid| ppid.parse().ok())
        .ok_or_else(|| io::Error::other(format!("/proc/{pid}/stat has no parent")))
}

/// Whether one of `pid`'s descriptors is open on `file`, a device and inode pair, and holds an
/// exclusive `flock` on it. A process whose descriptors cannot be read, such as another user's,
/// holds nothing for us.
fn holds_in(pid: u32, file: (u64, u64)) -> bool {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        // Following the descriptor's link stats the open file itself, as `stat` on the path does.
        std::fs::metadata(entry.path()).is_ok_and(|meta| (meta.dev(), meta.ino()) == file)
            && std::fs::read_to_string(
                Path::new(&format!("/proc/{pid}/fdinfo")).join(entry.file_name()),
            )
            .is_ok_and(|info| info.lines().any(exclusive_flock))
    })
}

/// A `lock:` line of a descriptor's fdinfo for an exclusive `flock`, such as
/// `lock:\t1: FLOCK  ADVISORY  WRITE 4321 103:0a:1234 0 EOF`. The kernel lists there only the locks
/// that the descriptor's own open file holds.
fn exclusive_flock(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("lock:") else {
        return false;
    };
    let fields: Vec<&str> = rest.split_whitespace().collect();
    matches!(fields.as_slice(), [_, "FLOCK", _, "WRITE", ..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn only_an_exclusive_flock_counts() {
        assert!(exclusive_flock(
            "lock:\t1: FLOCK  ADVISORY  WRITE 9 103:0a:1234 0 EOF"
        ));
        assert!(!exclusive_flock(
            "lock:\t1: FLOCK  ADVISORY  READ 9 103:0a:1234 0 EOF"
        ));
        assert!(!exclusive_flock(
            "lock:\t1: POSIX  ADVISORY  WRITE 9 103:0a:1234 0 EOF"
        ));
        assert!(!exclusive_flock("pos:\t0"));
    }

    // A script that runs `flock -x 9` and then `exec fastgate run` holds the lock in the run's own
    // process, so the search must start there, not at its parent.
    #[test]
    fn a_run_that_holds_the_lock_itself_is_its_own_holder() {
        let dir = tempfile::tempdir().expect("temp");
        let lock = dir.path().join("ctl-gate.lock");
        let file = std::fs::File::create(&lock).expect("lock file");
        file.lock_shared().expect("share the lock");
        assert!(
            !holds(&lock).expect("read the holders"),
            "a shared lock holds nothing"
        );
        file.lock().expect("take the lock");
        let held = holds(&lock).expect("read the holders");
        file.unlock().expect("release the lock");
        assert!(held, "this process holds the lock");
        assert!(!holds(&lock).expect("read the holders"), "nobody holds it");
    }

    // The holder first keeps the lock's file open with no lock while it locks another file, then
    // locks the lock's file too, as CTL's scripts do with flock(1) on a shell descriptor.
    #[test]
    fn a_holder_is_found_by_its_open_file_and_a_process_beside_this_one_is_no_holder() {
        use std::io::{BufRead, Write};
        let dir = tempfile::tempdir().expect("temp");
        let lock = dir.path().join("ctl-gate.lock");
        std::fs::write(&lock, b"").expect("lock file");
        let meta = std::fs::metadata(&lock).expect("stat");
        let file = (meta.dev(), meta.ino());
        let mut holder = Command::new("/bin/bash")
            .args([
                "-c",
                r#"exec 9>>"$1" 8>>"$2"; flock -x 8; echo one; read -r _; flock -x 9; echo two; exec sleep 30"#,
                "holder",
            ])
            .args([&lock, &dir.path().join("other")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("start the holder");
        let pid = holder.id();
        let mut said = std::io::BufReader::new(holder.stdout.take().expect("pipe")).lines();
        let mut step = |reply: bool| {
            if reply {
                writeln!(holder.stdin.as_mut().expect("stdin"), "go").expect("tell the holder");
            }
            said.next().expect("a line").expect("the holder speaks");
            holds_in(pid, file)
        };
        let open_only = step(false);
        let locked = step(true);
        let beside = holds(&lock).expect("read the holders");
        holder.kill().expect("stop the holder");
        holder.wait().expect("reap the holder");
        assert!(
            !open_only,
            "an open file with no lock, beside a lock on another file"
        );
        assert!(locked, "the holder's descriptor carries the lock");
        assert!(
            !holds_in(std::process::id(), file),
            "this process holds nothing"
        );
        assert!(!beside, "the holder is no ancestor");
        assert_eq!(
            parent(std::process::id()).expect("own parent"),
            rustix::process::getppid().map_or(0, |pid| pid.as_raw_nonzero().get() as u32)
        );
    }
}
