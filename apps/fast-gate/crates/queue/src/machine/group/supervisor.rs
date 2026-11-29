//! Identify fallback launchers that may survive loss of the runtime ledger.

use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const SUPERVISOR_TAG: &std::ffi::CStr = c"fgwatch";

pub(crate) fn tag_supervisor() -> io::Result<()> {
    rustix::thread::set_name(SUPERVISOR_TAG).map_err(Into::into)
}

/// A library launcher may run on a worker thread. Inspect the leader first, then its threads.
fn find_tag(process: &Path) -> io::Result<bool> {
    if tag_at(&process.join("comm"))? {
        return Ok(true);
    }
    let tasks = match std::fs::read_dir(process.join("task")) {
        Ok(tasks) => tasks,
        Err(e) if super::super::procs::vanished(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    for task in tasks {
        if tag_at(&task?.path().join("comm"))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn tag_at(path: &Path) -> io::Result<bool> {
    let mut text = [0_u8; 16];
    let size = match std::fs::File::open(path).and_then(|mut f| f.read(&mut text)) {
        Ok(size) => size,
        Err(e) if super::super::procs::vanished(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    Ok(text[..size].strip_suffix(b"\n") == Some(SUPERVISOR_TAG.to_bytes()))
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
                    Ok(false)
                }
            });
            match result {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(e) if super::super::procs::vanished(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    })
    .map_err(|e| format!("fallback launchers could not be observed: {e}"))
}
