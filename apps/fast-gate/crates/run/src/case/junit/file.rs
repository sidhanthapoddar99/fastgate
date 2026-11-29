//! The report file a runner wrote: read only when it is the runner's own, and kept masked.

use super::parse;
use crate::case::CaseResult;
use crate::folder::Folder;
use std::time::SystemTime;

/// The cases in the report a runner started at `since` wrote as `name` in `folder`: `None` when it
/// wrote none, an error when the file is not the runner's own (see [`Folder::read`]), is not
/// UTF-8, or is not a whole JUnit document. Whatever it holds, the file is then replaced by its
/// text through `mask`, read lossily when it is not UTF-8, because a file kept in the run's folder
/// holds raw test output, secrets included.
#[cfg(test)]
pub fn read_kept(
    folder: &Folder,
    name: &str,
    since: SystemTime,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    read_copy(folder, name, since, folder, name, mask)
}

/// Reads private evidence and publishes only the masked copy.
pub fn read_copy(
    folder: &Folder,
    name: &str,
    since: SystemTime,
    retained: &Folder,
    retained_name: &str,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    let Some(bytes) = folder.read(name, Some(since))? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    let masked = retained.replace(retained_name, mask(&text).as_bytes());
    let parsed = match std::str::from_utf8(&bytes) {
        Ok(xml) => parse(xml),
        Err(e) => Err(format!("it is not UTF-8: {e}")),
    };
    masked.map_err(|e| format!("it could not be replaced masked: {e}"))?;
    parsed.map(Some)
}
