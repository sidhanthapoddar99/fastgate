use super::refusal;
use fastgate_diag::Result;
use rustix::fs::{self, CWD, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// A waiting gate can have a different cwd and still owns the checkout lock.
pub(super) fn gate_idle(git_dir: &Path, slot: &Path) -> Result<()> {
    let lock = git_dir.join("ctl-gate.lock");
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match fs::openat(CWD, &lock, flags, Mode::empty()) {
        Ok(fd) => std::fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => {
            return Err(refusal(
                slot,
                format!("cannot open the checkout's gate lock: {e}"),
            ));
        }
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(refusal(
            slot,
            "the checkout's gate lock is not a regular file",
        ));
    }
    fs::flock(&file, FlockOperation::NonBlockingLockExclusive).map_err(|e| {
        if e == Errno::WOULDBLOCK {
            refusal(slot, "a gate holds the checkout's ctl-gate.lock")
        } else {
            refusal(
                slot,
                format!("cannot inspect the checkout's gate lock: {e}"),
            )
        }
    })
}

pub(super) fn no_process_in(slot: &Path) -> Result<()> {
    let fail = |e| refusal(slot, format!("could not inspect processes: {e}"));
    std::fs::read_link("/proc/self/cwd").map_err(fail)?;
    let own_pid = std::process::id();
    for entry in std::fs::read_dir("/proc").map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let pid = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok());
        if let Some(pid) = pid
            && pid != own_pid
        {
            check_process(&entry.path(), pid, slot)?;
        }
    }
    Ok(())
}

fn check_process(proc: &Path, pid: u32, slot: &Path) -> Result<()> {
    match std::fs::read_link(proc.join("cwd")) {
        Ok(cwd) if in_slot(&cwd, slot) => {
            let name = std::fs::read_to_string(proc.join("comm"))
                .unwrap_or_else(|_| "unknown process".to_owned());
            Err(refusal(
                slot,
                format!(
                    "process {:?} (PID {pid}) is using the worktree",
                    name.trim()
                ),
            ))
        }
        Ok(_) => Ok(()),
        // Linux also hides cwd for ordinary desktop services and non-dumpable tasks of this user.
        // Those are not evidence of a checkout match. Managed gates also hold the checkout lock.
        Err(e) if inaccessible_cwd(&e) => Ok(()),
        Err(e) => Err(refusal(
            slot,
            format!("cannot identify the working directory of PID {pid}: {e}"),
        )),
    }
}

fn in_slot(path: &Path, slot: &Path) -> bool {
    path.starts_with(slot)
        || path
            .as_os_str()
            .as_bytes()
            .strip_suffix(b" (deleted)")
            .is_some_and(|cwd| Path::new(OsStr::from_bytes(cwd)).starts_with(slot))
}

fn inaccessible_cwd(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::PermissionDenied
    ) || error.raw_os_error() == Some(Errno::SRCH.raw_os_error())
}
