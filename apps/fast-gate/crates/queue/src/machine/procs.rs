//! Processes: a process's start time, the processes that hold a file open, and stopping them.
//! A lease's lock lives in an open file every process of the run inherits, so "the processes that
//! hold the lease open" is exactly the run's process tree.

use super::parse;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::path::Path;

/// This process's ID and start time, as a record names its holder.
pub fn this_process() -> (u32, u64) {
    let pid = std::process::id();
    (pid, start_of(pid).unwrap_or(0))
}

/// A process's start time in clock ticks since boot, or `None` when it is gone.
pub fn start_of(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse::start_time(&stat)
}

/// Whether process `pid` is alive and is the one that started at `start`.
pub fn same_process(pid: u32, start: u64) -> bool {
    start_of(pid) == Some(start)
}

/// Every process this user can see that has `file` open. A process that exits during the scan is
/// left out, and one whose descriptors cannot be read, such as another user's, is too.
pub fn holders(file: &Path) -> Vec<u32> {
    let Ok(file) = file.canonicalize() else {
        return Vec::new();
    };
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found: Vec<u32> = procs
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| holds(*pid, &file))
        .collect();
    found.sort_unstable();
    found
}

/// Whether process `pid` has `file` open.
pub fn has_open(pid: u32, file: &Path) -> bool {
    file.canonicalize().is_ok_and(|f| holds(pid, &f))
}

fn holds(pid: u32, file: &Path) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.filter_map(Result::ok)
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == file))
}

/// Sends SIGTERM to each process. A process that is already gone is not an error.
pub fn terminate(pids: &[u32]) -> fast_gate_diag::Result<()> {
    for &pid in pids {
        let Some(p) = rustix::process::Pid::from_raw(pid as i32) else {
            continue;
        };
        match rustix::process::kill_process(p, rustix::process::Signal::TERM) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(e) => {
                return Err(Box::new(Diagnostic::error(
                    &code::SIGNAL_FAILED,
                    format!("process {pid} could not be sent SIGTERM: {e}"),
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_itself_and_holds_its_own_open_file() {
        let (pid, start) = this_process();
        assert!(same_process(pid, start));
        assert!(!same_process(pid, start + 1));
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("held");
        let file = std::fs::File::create(&path).expect("create");
        assert_eq!(holders(&path), vec![pid]);
        drop(file);
        assert!(holders(&path).is_empty());
    }
}
