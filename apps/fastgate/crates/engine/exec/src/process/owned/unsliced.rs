//! Ownership where a run has no slice: its trees live in Jobs and process groups that their homes
//! end and count, so a stop here kills the direct children it knows and cannot count the rest.

use std::process::Child;

/// Whether `child` exited.
pub(super) fn try_wait(child: &mut Child) -> std::io::Result<Option<std::process::ExitStatus>> {
    child.try_wait()
}

/// Kills an unreaped leader.
pub(super) fn kill_leader(child: &mut Child) -> Result<(), String> {
    child.kill().map_err(|e| e.to_string())
}

/// No count of the run's processes is read here, so retirement is never claimed proved.
pub(super) fn stop_everything() -> Result<(), String> {
    Err("this platform's stop does not count the processes of the run".to_owned())
}

/// The run's scratch is a temporary folder removed when its owner drops it.
pub(super) fn clean_scratch(_path: &std::path::Path, _keep_records: bool) -> Result<(), String> {
    Ok(())
}
