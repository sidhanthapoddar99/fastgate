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

use fastgate_base::proc::{self, Seen};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// True when this process, or a process above it, holds `lock` with an exclusive `flock`. A
/// script that takes the lock and then runs `exec fastgate` holds it in this very process.
pub(super) fn holds(lock: &Path) -> io::Result<bool> {
    let meta = std::fs::metadata(lock)?;
    let file = (meta.dev(), meta.ino());
    held_from(std::process::id(), look, |pid| holds_in(pid, file)).map_err(io::Error::other)
}

/// Whether process `me`, or one above it as `look` shows each parent and start, is one that `holds`
/// the lock. An error when the processes above cannot be told, because a no waits for a lock that
/// this process's own ancestor may hold.
fn held_from(
    me: u32,
    look: impl FnMut(u32) -> Result<Seen<(u32, u64)>, String>,
    holds: impl Fn(u32) -> bool,
) -> Result<bool, String> {
    proc::climb(me, look, |&link| link, |pid, _| holds(pid).then_some(true))
        .map(proc::Climbed::known)
        .map_err(|why| format!("whether its holder started this run cannot be told: {why}"))
}

fn look(pid: u32) -> Result<Seen<(u32, u64)>, String> {
    let link = |stat: proc::Stat<'_>| Some((stat.parent()?, stat.start_time()?));
    let read = |path: &Path| std::fs::read(path);
    proc::look(pid, read, |stat| {
        proc::Stat::parse_bytes(stat).and_then(link)
    })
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
        let lock = dir.path().join("fastgate-checkout.lock");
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

    /// The lock's path, when this test binary runs as the child of the shell that holds it.
    const HELD: &str = "FG_TEST_HELD_LOCK";

    // The shell closes its descriptor for the child, which then has only its parent to find.
    #[test]
    fn a_run_whose_parent_holds_the_lock_is_inside_the_holder() {
        if let Some(lock) = std::env::var_os(HELD) {
            assert!(!holds_in(std::process::id(), identity(Path::new(&lock))));
            return assert!(holds(Path::new(&lock)).expect("read the holders"));
        }
        let dir = tempfile::tempdir().expect("temp");
        let lock = dir.path().join("fastgate-checkout.lock");
        let ran = Command::new("/bin/bash")
            .args([
                "-c",
                r#"exec 9>>"$0"; flock -x 9; "$1" --exact "$2" 9>&-; exit $?"#,
            ])
            .arg(&lock)
            .arg(std::env::current_exe().expect("this test binary"))
            .arg("checkout_lock::enclosing::tests::a_run_whose_parent_holds_the_lock_is_inside_the_holder")
            .env(HELD, &lock)
            .output()
            .expect("start the holder");
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    }

    fn identity(lock: &Path) -> (u64, u64) {
        let meta = std::fs::metadata(lock).expect("stat");
        (meta.dev(), meta.ino())
    }

    // The holder first keeps the lock's file open with no lock while it locks another file, then
    // locks the file with flock(1) on a shell descriptor.
    #[test]
    fn a_holder_is_found_by_its_open_file_and_a_process_beside_this_one_is_no_holder() {
        use std::io::{BufRead, Write};
        let dir = tempfile::tempdir().expect("temp");
        let lock = dir.path().join("fastgate-checkout.lock");
        std::fs::write(&lock, b"").expect("lock file");
        let file = identity(&lock);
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
        let parent = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get() as u32);
        assert!(
            matches!(look(std::process::id()), Ok(Seen::Here((pid, _))) if Some(pid) == parent)
        );
    }

    /// Whether process 30 runs inside `holder`, when each process stands as `processes` gives its
    /// parent, until the first look at process 20. From then on they stand as in `after`.
    fn inside(holder: u32, processes: &[(u32, u32)], after: &[(u32, u32)]) -> Result<bool, String> {
        let mut now = processes;
        let look = |pid| {
            if pid == 20 {
                now = after;
            }
            let found = now.iter().find(|(at, _)| *at == pid);
            Ok(found.map_or(Seen::Gone, |&(_, parent)| Seen::Here((parent, 5))))
        };
        held_from(30, look, |pid| pid == holder)
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_this_run_inside_the_holder() {
        let before = [(30, 20), (20, 10), (10, 1), (1, 0)];
        assert_eq!(inside(10, &before, &before), Ok(true));
        // It ended, or a later process took its ID, or the kernel was taking it off the table.
        for parent in [None, Some((20, 1)), Some((20, 0))] {
            let after = [(30, 10), (10, 1), (1, 0)];
            let after: Vec<_> = after.into_iter().chain(parent).collect();
            assert_eq!(inside(10, &before, &after), Ok(true), "{parent:?}");
        }
    }

    // The look at a process and the look at its descriptors are two, and its ID can change hands
    // between them.
    #[test]
    fn a_holder_that_took_the_id_of_a_parent_that_ended_is_no_holder_above() {
        let before = [(30, 20), (20, 1), (1, 0)];
        let after = [(30, 1), (20, 1), (1, 0)];
        assert_eq!(inside(20, &before, &after), Ok(false));
    }

    #[test]
    fn a_holder_is_found_at_any_depth_and_as_process_1() {
        let deep = |pid| Ok(Seen::Here((pid - 1, 5)));
        for (holder, held) in [(300, true), (2, true), (1, true), (301, false)] {
            assert_eq!(held_from(300, deep, |pid| pid == holder), Ok(held));
        }
    }

    #[test]
    fn parents_that_keep_ending_are_an_error_and_never_a_no() {
        let above = |parent| {
            move |pid| match pid {
                30 => Ok(Seen::Here((20, 5))),
                _ => Ok(parent),
            }
        };
        let answer = held_from(30, above(Seen::Gone), |_| false);
        assert!(answer.is_err_and(|why| why.contains("kept ending")));
        // Nothing tells who runs above a process that `/proc` hides, so the run waits.
        assert_eq!(held_from(30, above(Seen::Hidden), |_| false), Ok(false));
    }
}
