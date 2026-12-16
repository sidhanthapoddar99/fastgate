//! One process's write charge, pinned to the identity the tree scan saw.

#[cfg(feature = "test-isolation")]
mod facts;

use super::Task;
use fastgate_base::proc::vanished;
use rustix::fs::{Mode, OFlags, open, openat};
use std::fs::File;
use std::io::{self, Read};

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
    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed process counter");
    let identity = || -> Result<Option<Task>, Fault> {
        let rows = file("stat", "open stat", "read stat")?;
        let stat = Task::parse(&rows).ok_or_else(|| ("parse stat", malformed()))?;
        Ok(
            (!stat.dead && (stat.started, stat.parent) == (expected.started, expected.parent))
                .then_some(stat),
        )
    };
    let still_owned = || -> Result<bool, Fault> {
        let Some(stat) = identity()? else {
            return Ok(false);
        };
        if stat.zombie && stat.runs() {
            confirm_group_exit(pid, || Ok(identity()?.is_some()))?;
        }
        // A zombie's io can belong to root. Its charge passes to its
        // parent at wait, and the final sample requires all charges back.
        Ok(!stat.zombie)
    };
    if !still_owned()? {
        return Ok(None);
    }
    let rows = file("io", "open io", "read io")?;
    let bytes = std::str::from_utf8(&rows)
        .ok()
        .and_then(crate::process::writes::proc_bytes)
        .ok_or_else(|| ("parse io", malformed()))?;
    Ok(still_owned()?.then_some(bytes))
}

/// The leader can become a zombie while the last threads are exiting.
/// Give them one polling interval. A group still doing work must not
/// disappear from the meter just because its leader exited.
fn confirm_group_exit(pid: u32, same: impl FnOnce() -> Result<bool, Fault>) -> Result<(), Fault> {
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    let id =
        Pid::from_raw(pid as i32).ok_or_else(|| ("pin leader", io::Error::other("invalid pid")))?;
    let fd = pidfd_open(id, PidfdFlags::empty()).map_err(|e| ("pin leader", e.into()))?;
    // The number may have changed hands before pidfd_open. Verify the
    // original start and parent through the already open proc directory.
    if !same()? {
        return Ok(());
    }
    match fastgate_base::process::linux::exited_within(&fd, crate::capabilities::LAUNCHER_POLL) {
        Ok(true) => Ok(()),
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
        confirm_group_exit(std::process::id(), || Ok(false)).unwrap();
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
