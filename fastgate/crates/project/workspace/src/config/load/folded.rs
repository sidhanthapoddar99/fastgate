//! A value whose text goes on in the line below it. YAML joins the lines, and most often the lower
//! one was meant as a value of its own, so a fault about such a value names that line.

use crate::config::tree::yaml_doc;
use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Adds the line to look at to each of `faults` about such a value. `contents` has the text of each
/// file that was read.
pub(super) fn tell(
    faults: Vec<Diagnostic>,
    root: &Path,
    contents: &BTreeMap<PathBuf, Option<String>>,
) -> Vec<Diagnostic> {
    let noted = |fault: Diagnostic| match below(&fault, root, contents) {
        Some(line) => fault.note(format!(
            "the text of this value goes on in line {line}: look at the indentation of that line"
        )),
        None => fault,
    };
    faults.into_iter().map(noted).collect()
}

fn below(
    fault: &Diagnostic,
    root: &Path,
    contents: &BTreeMap<PathBuf, Option<String>>,
) -> Option<u32> {
    let at = fault.location.as_ref()?;
    let (line, column) = at.line.zip(at.column)?;
    if at.file.extension().is_none_or(|ending| ending != "yaml") {
        return None;
    }
    let text = contents.get(&root.join(&at.file))?.as_deref()?;
    yaml_doc::goes_on(text, line, column)
}
