//! A target's process tree when the guard is off and no cgroup holds it. fast-gate becomes a child
//! subreaper, so a process its children leave behind is re-parented to fast-gate instead of to
//! init, and the tree can still be found by walking `/proc` from fast-gate's own ID.
//!
//! While a target's tree is looked at, fast-gate starts no process of its own beside it: `git`
//! runs before the targets, never beside them. So a target's tree is every live descendant of
//! fast-gate, whatever its process group, because a process can join fast-gate's own group and
//! must not escape by it. A process table that cannot be read whole gives no answer, never an
//! empty tree.

use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use std::collections::{BTreeMap, BTreeSet};

/// Makes fast-gate the reaper of every process its children leave behind.
pub fn become_subreaper() -> Result<(), String> {
    nix::sys::prctl::set_child_subreaper(true)
        .map_err(|e| format!("fast-gate could not become a child subreaper: {e}"))
}

/// One process as `/proc/<pid>/stat` gives it.
struct Proc {
    parent: i32,
    group: i32,
    /// Its leader has ended and no thread of it still runs.
    zombie: bool,
}

/// What one look at the process table found: every process it could read, and why any could not
/// be. A look with an error found only part of the table, so it proves nothing ended, but every
/// process it did find can still be killed.
struct Scan {
    own: i32,
    procs: BTreeMap<i32, Proc>,
    errors: Vec<String>,
}

impl Scan {
    fn live(&self) -> Vec<i32> {
        descendants(self.own, &self.procs)
            .into_iter()
            .filter(|p| self.procs.get(p).is_some_and(|x| !x.zombie))
            .collect()
    }
}

/// Every live process seen and the scan's first observation error. A partial scan
/// still has enough information to signal the processes it did find.
pub fn leftovers() -> (Vec<i32>, Option<String>) {
    let scan = scan();
    (scan.live(), scan.errors.into_iter().next())
}

/// Once known groups are signalled or seen to have ended, reap adopted children and
/// confirm there is no live child with the kernel, including an unobserved daemon.
pub fn no_children() -> Result<bool, String> {
    loop {
        match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
            Err(nix::errno::Errno::ECHILD) => return Ok(true),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(e) => return Err(format!("the subreaper could not check for children: {e}")),
            Ok(nix::sys::wait::WaitStatus::StillAlive) => return Ok(false),
            Ok(_) => {}
        }
    }
}

pub fn kill_seen(pids: &[i32]) {
    for pid in pids {
        let _ = kill(Pid::from_raw(*pid), Signal::SIGKILL);
    }
}

/// Kills every live process of the targets' trees, pass after pass, because a process can start
/// another while the pass before kills it, and every group of a child fast-gate started and has not
/// reaped, which no failed read can hide; then reaps those that were fast-gate's own children.
/// A pass that cannot read the whole table still kills what it found, and the passes go on until
/// the deadline. `Ok(true)` once a whole look finds none left, `Ok(false)` when some outlive the
/// wait, or why the table could not be read when no whole look was had at the end.
pub fn kill_all() -> Result<bool, String> {
    kill_passes(
        &mut || {
            super::owned::kill_groups();
            reap();
            scan()
        },
        &mut |pid| {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
        },
        &mut |pass| super::scope::wait(std::time::Duration::from_secs(5), pass),
    )
}

/// The passes of [`kill_all`], apart from the process table: `look` reads it, `kill` kills one
/// process, and `until` runs a pass until it says the tree is gone or the deadline passes.
fn kill_passes(
    look: &mut dyn FnMut() -> Scan,
    kill: &mut dyn FnMut(i32),
    until: &mut dyn FnMut(&mut dyn FnMut() -> bool) -> bool,
) -> Result<bool, String> {
    let mut first_error = None;
    let gone = until(&mut || {
        let scan = look();
        let left = scan.live();
        for pid in &left {
            kill(*pid);
        }
        if let Some(why) = scan.errors.first() {
            first_error.get_or_insert_with(|| why.clone());
        }
        scan.errors.is_empty() && left.is_empty()
    });
    first_error.map_or(Ok(gone), Err)
}

/// Reaps the targets' processes that ended as fast-gate's own children, so none stays a zombie:
/// those left to fast-gate as their reaper. A child in fast-gate's own process group, such as a
/// `systemctl` call, is left to the thread that waits for it, and a child fast-gate started for a
/// target is left to the launcher, which keeps it unreaped until its tree retired, so its group's
/// ID is never given to another process meanwhile. A zombie left this way has ended, so no scan
/// counts it.
pub fn reap() {
    let scan = scan();
    let started = super::owned::children();
    let group = scan.procs.get(&scan.own).map_or(scan.own, |p| p.group);
    for (pid, p) in &scan.procs {
        if p.parent == scan.own && p.zombie && p.group != group && !started.contains(pid) {
            let _ = waitpid(Pid::from_raw(*pid), Some(WaitPidFlag::WNOHANG));
        }
    }
}

/// Every process in `/proc`. A process that ended between the listing and the read is left out,
/// because it is gone; any other failure, a listing or a stat that cannot be read, is kept as an
/// error, and the rest of the table is still read.
fn scan() -> Scan {
    let own = std::process::id() as i32;
    let mut scan = Scan {
        own,
        procs: BTreeMap::new(),
        errors: Vec::new(),
    };
    let listing = match std::fs::read_dir("/proc") {
        Ok(l) => l,
        Err(e) => {
            scan.errors.push(format!("/proc could not be listed: {e}"));
            return scan;
        }
    };
    for entry in listing {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                scan.errors.push(format!("/proc could not be listed: {e}"));
                continue;
            }
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        match read_proc(&entry.path()) {
            Ok(Some(p)) => {
                scan.procs.insert(pid, p);
            }
            Ok(None) => {}
            Err(why) => scan.errors.push(why),
        }
    }
    scan
}

/// One process, from its folder in `/proc`, `None` when it has already ended. A leader that ended
/// while other threads of it still run is live, because its work goes on.
fn read_proc(dir: &std::path::Path) -> Result<Option<Proc>, String> {
    let Some(mut p) = read_stat(&dir.join("stat"))? else {
        return Ok(None);
    };
    if p.zombie {
        p.zombie = !threads_run(dir)?;
    }
    Ok(Some(p))
}

/// Whether any thread of the process at `dir` still runs.
fn threads_run(dir: &std::path::Path) -> Result<bool, String> {
    let tasks = dir.join("task");
    let listing = match std::fs::read_dir(&tasks) {
        Ok(l) => l,
        Err(e) if gone(&e) => return Ok(false),
        Err(e) => return Err(format!("{} could not be listed: {e}", tasks.display())),
    };
    for entry in listing {
        let entry = entry.map_err(|e| format!("{} could not be listed: {e}", tasks.display()))?;
        if read_stat(&entry.path().join("stat"))?.is_some_and(|t| !t.zombie) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One process's or thread's stat, `None` when it has already ended.
fn read_stat(path: &std::path::Path) -> Result<Option<Proc>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_stat(&text)
            .map(Some)
            .ok_or_else(|| format!("{} could not be read: {text:?}", path.display())),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Whether a read failed because the process ended: its folder is gone, or the kernel says no
/// such process.
fn gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
        || e.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32)
}

/// The fields after the command name, which may hold spaces and parentheses, so the text is cut at
/// the last `)`: state, parent, process group.
fn parse_stat(text: &str) -> Option<Proc> {
    let rest = &text[text.rfind(')')? + 1..];
    let mut f = rest.split_whitespace();
    let state = f.next()?;
    Some(Proc {
        parent: f.next()?.parse().ok()?,
        group: f.next()?.parse().ok()?,
        zombie: state == "Z",
    })
}

fn descendants(root: i32, procs: &BTreeMap<i32, Proc>) -> BTreeSet<i32> {
    let mut found = BTreeSet::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, p) in procs {
            if p.parent == parent && found.insert(*pid) {
                frontier.push(*pid);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stat_line_with_spaces_and_parens_in_its_name_parses() {
        let p = parse_stat("123 (a (b) c) S 7 99 99 0").expect("parses");
        assert_eq!((p.parent, p.group, p.zombie), (7, 99, false));
        assert!(parse_stat("123 (x) Z 1 5 5").expect("parses").zombie);
    }

    #[test]
    fn a_stat_that_cannot_be_read_is_an_error_and_one_that_is_gone_is_not() {
        let dir = tempfile::tempdir().expect("temp");
        let bad = dir.path().join("stat");
        std::fs::write(&bad, "garbage").expect("write");
        assert!(read_stat(&bad).is_err(), "an unreadable stat is no answer");
        assert!(
            read_stat(dir.path()).is_err(),
            "a stat that is a folder is no answer"
        );
        assert_eq!(
            read_stat(&dir.path().join("gone")).map(|p| p.is_none()),
            Ok(true)
        );
    }

    #[test]
    fn descendants_follow_every_generation() {
        let p = |parent| Proc {
            parent,
            group: 0,
            zombie: false,
        };
        let procs = BTreeMap::from([(2, p(1)), (3, p(2)), (4, p(3)), (9, p(8))]);
        assert_eq!(descendants(1, &procs), BTreeSet::from([2, 3, 4]));
    }
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    /// A process folder as `/proc` shows one: its stat, and a stat per thread.
    fn proc_dir(leader: &str, threads: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("temp");
        std::fs::write(d.path().join("stat"), format!("9 (w) {leader} 1 9 9 0")).expect("write");
        for (i, state) in threads.iter().enumerate() {
            let t = d.path().join("task").join(format!("{}", 9 + i));
            std::fs::create_dir_all(&t).expect("mkdir");
            std::fs::write(t.join("stat"), format!("9 (w) {state} 1 9 9 0")).expect("write");
        }
        d
    }

    #[test]
    fn a_leader_that_ended_while_its_threads_run_is_live() {
        let working = proc_dir("Z", &["Z", "R"]);
        assert!(
            !read_proc(working.path())
                .expect("read")
                .expect("there")
                .zombie
        );
        let ended = proc_dir("Z", &["Z"]);
        assert!(
            read_proc(ended.path())
                .expect("read")
                .expect("there")
                .zombie
        );
        let unseen = proc_dir("Z", &[]);
        std::fs::create_dir_all(unseen.path().join("task/10")).expect("mkdir");
        std::fs::write(unseen.path().join("task/10/stat"), "garbage").expect("write");
        assert!(
            read_proc(unseen.path()).is_err(),
            "a thread that cannot be read is no answer"
        );
    }
}

#[cfg(test)]
mod kill_tests {
    use super::*;

    fn proc(parent: i32) -> Proc {
        Proc {
            parent,
            group: parent,
            zombie: false,
        }
    }

    /// Runs `kill_passes` for `passes` passes over the looks `looks` gives, and returns what it
    /// answered and every process it killed.
    fn passes(
        passes: usize,
        looks: &mut dyn FnMut(usize) -> Scan,
    ) -> (Result<bool, String>, Vec<i32>) {
        let mut killed = Vec::new();
        let mut n = 0;
        let answer = kill_passes(
            &mut || {
                n += 1;
                looks(n)
            },
            &mut |pid| killed.push(pid),
            &mut |pass| (0..passes).any(|_| pass()),
        );
        (answer, killed)
    }

    #[test]
    fn a_look_that_reads_part_of_the_table_still_kills_what_it_found_and_goes_on() {
        let (answer, killed) = passes(3, &mut |_| Scan {
            own: 1,
            procs: BTreeMap::from([(2, proc(1)), (3, proc(2))]),
            errors: vec!["/proc/9/stat could not be read".into()],
        });
        assert!(answer.is_err(), "a partial look proves nothing ended");
        assert_eq!(killed, [2, 3, 2, 3, 2, 3], "every pass kills what it found");
    }

    #[test]
    fn a_whole_look_that_finds_none_left_ends_the_passes() {
        let (answer, killed) = passes(5, &mut |n| Scan {
            own: 1,
            procs: if n == 1 {
                BTreeMap::from([(2, proc(1))])
            } else {
                BTreeMap::new()
            },
            errors: if n == 2 {
                vec!["a look that failed".into()]
            } else {
                Vec::new()
            },
        });
        assert_eq!(answer, Err("a look that failed".into()));
        assert_eq!(killed, [2]);
    }
}
