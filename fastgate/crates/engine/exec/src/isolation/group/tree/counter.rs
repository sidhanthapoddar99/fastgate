//! One process's write charge, pinned to the identity the tree scan saw.

#[cfg(feature = "test-isolation")]
mod facts;

use super::Task;
use fastgate_base::proc::vanished;
use rustix::fs::{Mode, OFlags, open, openat};
use std::fs::File;
use std::io::{self, Read};

const OPEN_IO: &str = "open io";

type Fault = (&'static str, io::Error);

pub(super) fn sample(pid: u32, expected: &Task) -> Result<Option<u64>, String> {
    match read(pid, expected) {
        Err((_, e)) if vanished(&e) => Ok(None),
        Err(fault) => {
            let message = describe(pid, expected.parent, fault);
            #[cfg(feature = "test-isolation")]
            facts::record(pid, expected);
            Err(message)
        }
        Ok(bytes) => Ok(bytes),
    }
}

fn read(pid: u32, expected: &Task) -> Result<Option<u64>, Fault> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = open(
        format!("/proc/{pid}"),
        flags | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map_err(|e| ("open process directory", io::Error::from(e)))?;
    let file = |name: &str, opening, reading| -> Result<Vec<u8>, Fault> {
        let fd =
            openat(&dir, name, flags, Mode::empty()).map_err(|e| (opening, io::Error::from(e)))?;
        let mut data = Vec::new();
        File::from(fd)
            .take(4096)
            .read_to_end(&mut data)
            .map_err(|e| (reading, e))?;
        Ok(data)
    };
    let stat = || {
        let rows = file("stat", "open stat", "read stat")?;
        Task::parse(&rows).ok_or_else(|| ("parse stat", malformed()))
    };
    read_pinned(pid, expected, stat, || file("io", OPEN_IO, "read io"))
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed process counter")
}

fn read_pinned(
    pid: u32,
    expected: &Task,
    stat: impl Fn() -> Result<Task, Fault>,
    io: impl FnOnce() -> Result<Vec<u8>, Fault>,
) -> Result<Option<u64>, Fault> {
    let state = || observe(pid, expected, &stat);
    if state()? != State::Live {
        return Ok(None);
    }
    let rows = match io() {
        // Exit makes io root-owned once it drops the memory map, which can fall
        // between stat and open. Only a verified exit defers this charge to wait
        // and the final drain. The pinned
        // directory disappearing is handled by sample as for any other read.
        Err((OPEN_IO, ref error))
            if error.raw_os_error() == Some(libc::EACCES) && state()? == State::Exited =>
        {
            return Ok(None);
        }
        result => result?,
    };
    let bytes = std::str::from_utf8(&rows)
        .ok()
        .and_then(crate::process::writes::proc_bytes)
        .ok_or_else(|| ("parse io", malformed()))?;
    Ok((state()? == State::Live).then_some(bytes))
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Live,
    Exited,
    Changed,
}

fn observe(
    pid: u32,
    expected: &Task,
    stat: impl Fn() -> Result<Task, Fault>,
) -> Result<State, Fault> {
    let same = |task: Task| (task.started, task.parent) == (expected.started, expected.parent);
    let task = stat()?;
    if !same(task) {
        return Ok(State::Changed);
    }
    // A task on its way out defers its charge to reap, as a zombie does.
    if !task.ending() {
        return Ok(State::Live);
    }
    if task.dead || task.alone() {
        return Ok(State::Exited);
    }
    confirm_group_exit(pid, || Ok(same(stat()?)))
}

/// The first thread can be ending, or a zombie, while other threads still exit. Its io file is
/// root-owned from the moment it drops the memory map, so the group's counter is closed until the
/// group ends. Give the other threads one polling interval. A group still doing work must not
/// disappear from the meter just because its first thread ended.
fn confirm_group_exit(
    pid: u32,
    same: impl FnOnce() -> Result<bool, Fault>,
) -> Result<State, Fault> {
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    let id =
        Pid::from_raw(pid as i32).ok_or_else(|| ("pin leader", io::Error::other("invalid pid")))?;
    let fd = pidfd_open(id, PidfdFlags::empty()).map_err(|e| ("pin leader", e.into()))?;
    // The number may have changed hands before pidfd_open. Verify the
    // original start and parent through the already open proc directory.
    if !same()? {
        return Ok(State::Changed);
    }
    match fastgate_base::process::linux::exited_within(&fd, crate::capabilities::LAUNCHER_POLL) {
        Ok(true) => Ok(State::Exited),
        Ok(false) => Err((
            "verify exit",
            io::Error::other("exited leader still has live threads"),
        )),
        Err(why) => Err(("verify exit", io::Error::other(why))),
    }
}

fn describe(pid: u32, parent: u32, (stage, error): Fault) -> String {
    let reader = std::process::id();
    let relation = if pid == reader {
        "self"
    } else if parent == reader {
        "own child"
    } else {
        "other"
    };
    format!(
        "process {pid} ({relation}, reader {reader}) write counter could not be read at {stage}: {error}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied_during_exit(
        stage: &'static str,
        errno: i32,
        after: impl Fn() -> Result<Task, Fault>,
    ) -> Result<Option<u64>, Fault> {
        denied_during_exit_of(std::process::id(), stage, errno, after)
    }

    /// Process `pid` reads live, then its io file refuses with `errno` at `stage`, and every
    /// later stat gives `after`.
    fn denied_during_exit_of(
        pid: u32,
        stage: &'static str,
        errno: i32,
        after: impl Fn() -> Result<Task, Fault>,
    ) -> Result<Option<u64>, Fault> {
        let opened = std::cell::Cell::new(false);
        let live = task("S", 1);
        read_pinned(
            pid,
            &live,
            || if opened.get() { after() } else { Ok(live) },
            || {
                opened.set(true);
                Err((stage, io::Error::from_raw_os_error(errno)))
            },
        )
    }

    fn task(state: &str, threads: u32) -> Task {
        flagged(state, threads, 0)
    }

    /// A task whose stat field 9, the kernel's per-task flags, is `flags`.
    fn flagged(state: &str, threads: u32, flags: u32) -> Task {
        let line =
            format!("1 (child) {state} 5 6 7 0 0 {flags} 0 0 0 0 0 0 0 0 0 0 {threads} 0 123");
        Task::parse(line.as_bytes()).unwrap()
    }

    /// The kernel's `PF_EXITING`, which `do_exit` sets before it drops the memory map.
    const EXITING: u32 = 0x4;

    #[test]
    fn a_task_past_its_memory_map_on_the_way_out_defers_the_charge_to_reap() {
        // Between exit_mm and exit_notify the task has no memory map, so its io file is
        // root-owned, while stat still shows it running.
        for state in ["R", "S", "D"] {
            let result =
                denied_during_exit("open io", libc::EACCES, || Ok(flagged(state, 1, EXITING)));
            assert_eq!(result.unwrap(), None, "{state}");
        }
    }

    #[test]
    fn an_exiting_leader_whose_other_threads_still_run_cannot_defer_the_charge() {
        // This process's own threads run on, so its group never shows as exited.
        let (stage, why) =
            denied_during_exit("open io", libc::EACCES, || Ok(flagged("R", 2, EXITING)))
                .unwrap_err();
        assert_eq!(stage, "verify exit");
        assert!(why.to_string().contains("live threads"), "{why}");
    }

    #[test]
    fn an_exiting_leader_of_a_group_that_has_ended_defers_the_charge_to_reap() {
        // A multi-threaded program that returns from main ends every thread through exit_group.
        // Its first thread drops the memory map, which makes the io file root-owned, while stat
        // still counts the others. Once the whole group has ended, its charge waits for reap.
        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
        let mut child =
            fastgate_base::launch::spawn(std::process::Command::new("sh").args(["-c", "exit 0"]))
                .unwrap();
        let id = WaitId::Pid(Pid::from_child(&child));
        waitid(id, WaitIdOptions::EXITED | WaitIdOptions::NOWAIT)
            .unwrap()
            .unwrap();
        for state in ["R", "S", "D"] {
            let result = denied_during_exit_of(child.id(), "open io", libc::EACCES, || {
                Ok(flagged(state, 3, EXITING))
            });
            assert_eq!(result.unwrap(), None, "{state}");
        }
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn an_exit_between_stat_and_open_io_defers_the_charge_to_reap() {
        for state in ["Z", "X"] {
            let result = denied_during_exit("open io", libc::EACCES, || Ok(task(state, 1)));
            assert_eq!(result.unwrap(), None);
        }
    }

    #[test]
    fn a_live_or_changed_task_cannot_clear_a_denial() {
        let mut changed_start = task("Z", 1);
        changed_start.started += 1;
        let mut reparented = task("Z", 1);
        reparented.parent += 1;
        for next in [task("S", 1), changed_start, reparented] {
            let (stage, error) =
                denied_during_exit("open io", libc::EACCES, || Ok(next)).unwrap_err();
            assert_eq!(stage, "open io");
            assert_eq!(error.raw_os_error(), Some(libc::EACCES));
        }
    }

    #[test]
    fn a_denied_leader_with_live_threads_cannot_defer_its_charge() {
        let (stage, _) =
            denied_during_exit("open io", libc::EACCES, || Ok(task("Z", 2))).unwrap_err();
        assert_eq!(stage, "verify exit");
    }

    #[test]
    fn a_failed_recheck_only_counts_as_gone_when_the_pinned_task_vanished() {
        for errno in [libc::ESRCH, libc::ENOENT, libc::EACCES, libc::EIO] {
            let (stage, error) = denied_during_exit("open io", libc::EACCES, || {
                Err(("open stat", io::Error::from_raw_os_error(errno)))
            })
            .unwrap_err();
            assert_eq!(stage, "open stat");
            assert_eq!(
                vanished(&error),
                matches!(errno, libc::ESRCH | libc::ENOENT)
            );
        }
    }

    #[test]
    fn only_eacces_at_open_io_can_be_reconsidered() {
        for (at, errno) in [("read io", libc::EACCES), ("open io", libc::EPERM)] {
            let (stage, error) =
                denied_during_exit(at, errno, || panic!("unexpected stat")).unwrap_err();
            assert_eq!(stage, at);
            assert_eq!(error.raw_os_error(), Some(errno));
        }
    }

    #[test]
    fn a_denial_names_the_reader_relation_operation_and_errno() {
        let reader = std::process::id();
        for (pid, parent, relation) in [
            (reader, 0, "self"),
            (reader + 1, reader, "own child"),
            (reader + 2, reader + 1, "other"),
        ] {
            let error = io::Error::from_raw_os_error(libc::EACCES);
            let why = describe(pid, parent, ("open io", error));
            assert!(
                why.contains(&format!("process {pid} ({relation}, reader {reader})")),
                "{why}"
            );
            assert!(
                why.contains("open io") && why.contains("os error 13"),
                "{why}"
            );
        }
    }

    #[test]
    fn a_thread_group_still_running_cannot_be_omitted_from_the_charge() {
        let (stage, why) = confirm_group_exit(std::process::id(), || Ok(true)).unwrap_err();
        assert_eq!(stage, "verify exit");
        assert!(why.to_string().contains("live threads"));
    }

    #[test]
    fn a_new_owner_of_the_pid_does_not_keep_the_previous_group_alive() {
        // The new pidfd points at a live process, but the pinned proc
        // directory no longer identifies the process the scan saw.
        assert_eq!(
            confirm_group_exit(std::process::id(), || Ok(false)).unwrap(),
            State::Changed
        );
        let (stage, _) = confirm_group_exit(std::process::id(), || {
            Err(("read stat", io::Error::other("unreadable")))
        })
        .unwrap_err();
        assert_eq!(stage, "read stat");
    }

    #[test]
    fn a_zombie_is_never_sampled_even_when_its_io_is_readable() {
        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
        let mut child =
            fastgate_base::launch::spawn(std::process::Command::new("sh").args(["-c", "exit 17"]))
                .unwrap();
        let id = WaitId::Pid(Pid::from_child(&child));
        waitid(id, WaitIdOptions::EXITED | WaitIdOptions::NOWAIT)
            .unwrap()
            .unwrap();
        let task =
            Task::parse(&std::fs::read(format!("/proc/{}/stat", child.id())).unwrap()).unwrap();
        let sample = sample(child.id(), &task);
        assert_eq!(child.wait().unwrap().code(), Some(17));
        assert!(task.zombie && !task.runs());
        assert_eq!(sample, Ok(None));
    }
}
