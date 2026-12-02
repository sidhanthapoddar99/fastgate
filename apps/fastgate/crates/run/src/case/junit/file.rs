//! The report file a runner wrote: read only when it is the runner's own, and kept masked.

use super::parse;
use crate::case::{CaseId, CaseResult};
use crate::folder::Folder;
use std::collections::HashMap;

/// How the runner identifies cases with the same JUnit name.
pub enum CaseNames {
    /// Nextest reconciles JUnit with an independent inventory and events.
    AsReported,
    /// A command's report supplies both the inventory and results for its cases.
    NumberDuplicates,
}

/// The cases in the report a producer wrote as `name` in its fresh `folder`: `None` when it
/// wrote none, an error when the file is not the runner's own (see [`Folder::read`]), is not
/// UTF-8, or is not a whole JUnit document. Retained summaries contain masked decoded fields.
#[cfg(test)]
pub fn read_kept(
    folder: &Folder,
    name: &str,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    read_copy(folder, name, folder, name, CaseNames::AsReported, mask)
}

/// Reads private evidence and publishes only the masked copy.
pub fn read_copy(
    folder: &Folder,
    name: &str,
    retained: &Folder,
    retained_name: &str,
    names: CaseNames,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    let Some(bytes) = folder.read(name)? else {
        return Ok(None);
    };
    let mut parsed = match std::str::from_utf8(&bytes) {
        Ok(xml) => parse(xml),
        Err(e) => Err(format!("it is not UTF-8: {e}")),
    };
    if let (CaseNames::NumberDuplicates, Ok(rows)) = (names, &mut parsed) {
        number_duplicates(rows);
    }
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

fn number_duplicates(rows: &mut [CaseResult]) {
    // Reserve every reported name before assigning any numbers, including names that
    // already look like a numbered case.
    let mut counts = HashMap::<CaseId, usize>::new();
    for row in rows.iter() {
        *counts.entry(row.id.clone()).or_default() += 1;
    }
    let mut positions = HashMap::<CaseId, usize>::new();
    for row in rows {
        if counts[&row.id] == 1 {
            continue;
        }
        let position = positions.entry(row.id.clone()).or_default();
        *position += 1;
        let mut id = CaseId(format!("{} [#{}]", row.id, position));
        while counts.contains_key(&id) {
            id.0.push('#');
        }
        counts.insert(id.clone(), 1);
        row.id = id;
    }
}
