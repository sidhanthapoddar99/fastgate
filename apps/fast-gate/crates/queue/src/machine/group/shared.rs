//! Locate the launcher's shared marker directory without depending on inherited environment.
use super::task_of;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(crate) const SHARED_MARKERS: &str = "_FASTGATE_SHARED_MARKERS";
pub(crate) const SHARED_ARGV0: &str = "fastgate-shared-handoff";
const SUPERVISOR_TAG: &str = "fgwatch-";

/// The FD stays open in the launcher and is close-on-exec for its children. The thread
/// name lets a descendant find the directory even after an intermediate env_clear.
pub(crate) fn tag_supervisor(markers: &Path) -> io::Result<std::fs::File> {
    let directory = std::fs::File::open(markers)?;
    let tag = std::ffi::CString::new(format!("{SUPERVISOR_TAG}{}", directory.as_raw_fd()))
        .map_err(io::Error::other)?;
    if tag.as_bytes().len() > 15 {
        return Err(io::Error::other(
            "the marker directory descriptor cannot be named",
        ));
    }
    rustix::thread::set_name(&tag)?;
    Ok(directory)
}

pub(crate) fn shared_markers() -> Result<Option<std::ffi::OsString>, String> {
    if let Some(explicit) = std::env::var_os(SHARED_MARKERS) {
        return Ok(Some(explicit));
    }
    let mut pid = std::process::id();
    while pid > 1 {
        let Some(task) = task_of(pid)? else {
            return Ok(None);
        };
        let process = PathBuf::from(format!("/proc/{pid}"));
        let marks = crate::bounded_io::with_deadline(move || {
            find_tag(&process)?
                .map(|fd| std::fs::read_link(process.join("fd").join(fd.to_string())))
                .transpose()
        })
        .map_err(|e| format!("the launcher's marker directory could not be read: {e}"))?;
        if let Some(path) = marks {
            return Ok(Some(path.into_os_string()));
        }
        pid = task.parent;
    }
    Ok(None)
}

/// A library launcher may run on a worker thread. Inspect the leader first, then its threads.
fn find_tag(process: &Path) -> io::Result<Option<u32>> {
    if let Some(fd) = tag_at(&process.join("comm"))? {
        return Ok(Some(fd));
    }
    let tasks = match std::fs::read_dir(process.join("task")) {
        Ok(tasks) => tasks,
        Err(e) if super::super::procs::vanished(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    for task in tasks {
        if let Some(fd) = tag_at(&task?.path().join("comm"))? {
            return Ok(Some(fd));
        }
    }
    Ok(None)
}

fn tag_at(path: &Path) -> io::Result<Option<u32>> {
    let mut text = [0_u8; 16];
    let size = match std::fs::File::open(path).and_then(|mut f| f.read(&mut text)) {
        Ok(size) => size,
        Err(e) if super::super::procs::vanished(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(std::str::from_utf8(&text[..size])
        .ok()
        .and_then(|s| s.trim_end().strip_prefix(SUPERVISOR_TAG))
        .and_then(|n| n.parse().ok()))
}

/// A fallback launcher can survive the logout that removed its ledger.
pub(crate) fn live_supervisor() -> Result<bool, String> {
    let uid = rustix::process::geteuid().as_raw();
    crate::bounded_io::with_deadline(move || {
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            if !entry
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let process = entry.path();
            let result = process.metadata().and_then(|metadata| {
                if metadata.uid() == uid {
                    find_tag(&process)
                } else {
                    Ok(None)
                }
            });
            match result {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(e) if super::super::procs::vanished(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    })
    .map_err(|e| format!("fallback launchers could not be observed: {e}"))
}
