//! Ownership where a run has no slice: its trees live in Jobs and process groups that their homes
//! end and count. On macOS a stop ends every group the homes hold and shows each one empty; on
//! Windows it ends every Job the homes hold and shows each one empty by the kernel's count.

use std::process::Child;

/// Whether `child` exited.
pub(super) fn try_wait(child: &mut Child) -> std::io::Result<Option<std::process::ExitStatus>> {
    child.try_wait()
}

/// Kills an unreaped leader.
pub(super) fn kill_leader(child: &mut Child) -> Result<(), String> {
    child.kill().map_err(|e| e.to_string())
}

/// How long the producers are given to end on their own before they are ended hard.
#[cfg(target_os = "macos")]
const POLITE: std::time::Duration = std::time::Duration::from_secs(1);

/// Asks every producer this process started to end, ends hard what is left, and says whether
/// each was shown gone.
#[cfg(target_os = "macos")]
pub(super) fn stop_everything() -> Result<(), String> {
    crate::isolation::darwin::producer::end_all(POLITE)
}

/// How long the Jobs that were ended are given to show empty.
#[cfg(windows)]
const EMPTY: std::time::Duration = std::time::Duration::from_secs(2);

/// Ends every Job the producers' homes hold, and says whether the kernel counted each one empty.
/// A Job has no polite step, so the end is hard.
#[cfg(windows)]
pub(super) fn stop_everything() -> Result<(), String> {
    crate::producer::end_jobs(EMPTY)
}

/// No count of the run's processes is read here, so retirement is never claimed proved.
#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn stop_everything() -> Result<(), String> {
    Err("this platform's stop does not count the processes of the run".to_owned())
}

/// The run's scratch is a temporary folder removed when its owner drops it.
pub(super) fn clean_scratch(_path: &std::path::Path, _keep_records: bool) -> Result<(), String> {
    Ok(())
}
