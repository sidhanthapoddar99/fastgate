//! The report file a runner wrote: read only when it is the runner's own, and kept masked.

use super::parse;
use crate::case::CaseResult;
use crate::folder::Folder;
use std::time::SystemTime;

/// The cases in the report a runner started at `since` wrote as `name` in `folder`: `None` when it
/// wrote none, an error when the file is not the runner's own (see [`Folder::read`]), is not
/// UTF-8, or is not a whole JUnit document. Retained summaries contain masked decoded fields.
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
    let parsed = match std::str::from_utf8(&bytes) {
        Ok(xml) => parse(xml),
        Err(e) => Err(format!("it is not UTF-8: {e}")),
    };
    let kept = match &parsed {
        Ok(rows) => {
            let rows: Vec<CaseResult> = rows
                .iter()
                .map(|row| {
                    let mut row = row.clone();
                    row.id.0 = mask(&row.id.0);
                    row.output = mask(&row.output);
                    row.message = row.message.as_deref().map(mask);
                    row
                })
                .collect();
            serde_json::to_vec(&rows).map_err(|e| e.to_string())?
        }
        Err(_) => br#"{"error":"the producer's report was unreadable"}"#.to_vec(),
    };
    retained
        .replace(retained_name, &kept)
        .map_err(|e| format!("the masked report summary could not be written: {e}"))?;
    parsed.map(Some)
}
