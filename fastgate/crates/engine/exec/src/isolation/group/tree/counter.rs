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
    let still_owned = || -> Result<bool, Fault> {
        let rows = file("stat", "open stat", "read stat")?;
        let stat = Task::parse(&rows).ok_or_else(|| ("parse stat", malformed()))?;
        // wait() can transfer a dead child's charge to the parent before proc unlinks it.
        Ok(!stat.dead && (stat.started, stat.parent) == (expected.started, expected.parent))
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
}
