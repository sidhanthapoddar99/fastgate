//! `[[rule]] owner` gave a changed file that no boundary owns to one target. Now such a file makes
//! the gate red, which says where it is missing.

use super::draft::Draft;
use super::note::NoteKind;
use super::plan::Plan;
use crate::config::form::yaml::Map;
use std::collections::BTreeSet;

/// How many files a note names.
const NAMED: usize = 8;

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>, project: &mut Map) {
    let old = draft.old;
    let owners = || {
        old.project
            .rule
            .iter()
            .filter(|rule| rule.value.owner.is_some())
    };
    if owners().next().is_none() {
        return;
    }
    project.put("strict", vec!["outside-boundaries".to_owned()]);
    let missing = missing(draft, plan);
    let files = match missing.len() {
        0 => String::new(),
        count => {
            let more = if count > NAMED { ", ..." } else { "" };
            let named = missing[..count.min(NAMED)].join("`, `");
            format!(". {count} files have no boundary yet: `{named}`{more}")
        }
    };
    for rule in owners() {
        let owner = rule.value.owner.as_ref().map_or("", |owner| &owner.value);
        let text = format!(
            "a changed file that no boundary has makes the gate red now \
             (`strict: [outside-boundaries]`), and `{owner}` no longer runs for it. Give each file \
             to a boundary, or name it in `.fastignore`{files}"
        );
        draft.note(NoteKind::Changed, &rule.source, text);
    }
}

/// The files of the project that no boundary has and that `.fastignore` does not name.
fn missing(draft: &Draft<'_>, plan: &Plan<'_>) -> Vec<String> {
    let text = draft.plain.get(super::paths::IGNORE).cloned();
    let text = text.or_else(|| {
        draft
            .old
            .files
            .get(std::path::Path::new(super::paths::IGNORE))
            .cloned()
    });
    let mut ignored = ignore::gitignore::GitignoreBuilder::new("");
    for line in text.unwrap_or_default().lines() {
        // A line that is no pattern is an error of the file itself, which `check` names.
        let _ = ignored.add_line(None, line);
    }
    let Ok(ignored) = ignored.build() else {
        return Vec::new();
    };
    let counts = |path: &&String| {
        let by_line = ignored.matched_path_or_any_parents(path.as_str(), false);
        by_line.is_whitelist() || !(by_line.is_ignore() || crate::boundary::is_doc(path))
    };
    let new = |path: &&String| !path.starts_with(".fastgate/") && path.as_str() != "fastgate.toml";
    let paths = &draft.old.paths;
    let owned = plan
        .boundaries
        .iter()
        .flat_map(|boundary| boundary.files.among(paths));
    let owned: BTreeSet<&usize> = owned.collect();
    let files = paths
        .iter()
        .enumerate()
        .filter(|(at, _)| !owned.contains(at));
    let files = files.map(|(_, path)| path).filter(new).filter(counts);
    let mut files: Vec<String> = files.cloned().collect();
    files.sort();
    files
}
