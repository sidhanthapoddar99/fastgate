//! `[[rule]] owner` gave a changed file that no boundary owns to one target. Now such a file makes
//! the gate red, which says where it is missing.

use super::draft::Draft;
use super::note::NoteKind;
use super::plan::cover::Globs;
use crate::boundary::{Tracking, default_ignored_as, is_for_editors};
use crate::config::form::yaml::{Map, Yaml};

/// How many files a note names.
const NAMED: usize = 8;

/// `pages` are the new boundaries, whose `paths` can hold more than the old ones did.
pub(super) fn write(draft: &mut Draft<'_>, pages: &[Map], project: &mut Map) {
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
    project.put("strict", vec!["unowned-code".to_owned()]);
    let missing = missing(draft, pages);
    let files = match missing.len() {
        0 => String::new(),
        count => {
            let more = match count.saturating_sub(NAMED) {
                0 => String::new(),
                more => format!(", and {more} more"),
            };
            let named = missing[..count.min(NAMED)].join("`, `");
            format!(". No boundary has these yet: `{named}`{more}")
        }
    };
    for rule in owners() {
        let owner = rule.value.owner.as_ref().map_or("", |owner| &owner.value);
        let text = format!(
            "a changed file that no boundary has makes the gate red now \
             (`strict: [unowned-code]`), and `{owner}` no longer runs for it. Give each file \
             to a boundary, or name it in `.fastignore`{files}"
        );
        draft.note(NoteKind::Changed, &rule.source, text);
    }
}

/// The files of the project that no boundary has and that `.fastignore` does not name.
fn missing(draft: &Draft<'_>, pages: &[Map]) -> Vec<String> {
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
        !by_line.is_ignore()
            && !default_ignored_as(path, Tracking::Tracked)
            && !is_for_editors(path)
    };
    let new = |path: &&String| !path.starts_with(".fastgate/") && path.as_str() != "fastgate.toml";
    let paths = &draft.old.paths;
    let owners: Vec<Globs> = pages.iter().map(files_of).collect();
    let alone = |path: &&String| !owners.iter().any(|owner| owner.holds(path));
    let files = paths.iter().filter(new).filter(counts).filter(alone);
    let mut files: Vec<String> = files.cloned().collect();
    files.sort();
    files
}

/// The files of a new boundary.
fn files_of(page: &Map) -> Globs {
    let Some(Yaml::List(paths)) = page.get("paths") else {
        return Globs::default();
    };
    Globs::new(paths.iter().filter_map(|path| match &path.value {
        Yaml::Text(path) => Some(path.as_str()),
        _ => None,
    }))
}
