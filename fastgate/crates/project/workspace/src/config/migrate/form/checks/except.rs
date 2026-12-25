//! `except`: files of a boundary that a check leaves out. The old config named them for the whole
//! project under `[gate.without-paths]`, and as `!` lines in the paths of a unit.

use crate::config::form::yaml::{Item, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::plan::cover::{Globs, joined};
use crate::config::migrate::form::plan::role::CheckKind;
use crate::config::migrate::form::plan::{Plan, Planned};

/// `own` with the files that the check leaves out, or `false` when that is all of them.
pub(super) fn add(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    boundary: &Planned<'_>,
    kind: CheckKind,
    own: Option<Yaml>,
) -> Option<Yaml> {
    if matches!(own, Some(Yaml::Bool(false))) {
        return own;
    }
    let left = left_out(draft, plan, boundary, kind);
    if left.is_empty() {
        return own;
    }
    let globs = Globs::new(left.iter().filter_map(text));
    if globs.spans(&boundary.files) {
        return Some(false.into());
    }
    let mut map = match own {
        Some(Yaml::Map(map)) => map,
        _ => Map::lines(),
    };
    map.put("except", left);
    map.sort(&["except"]);
    Some(map.into())
}

fn text(item: &Item) -> Option<&str> {
    match &item.value {
        Yaml::Text(text) => Some(text),
        _ => None,
    }
}

fn left_out(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    boundary: &Planned<'_>,
    kind: CheckKind,
) -> Vec<Item> {
    let without = &draft.old.project.gate.without_paths;
    let whole = match kind {
        CheckKind::Typecheck => &without.typecheck,
        CheckKind::Lint | CheckKind::Format => &without.lint,
    };
    let mut left: Vec<Item> = Vec::new();
    let mut add =
        |draft: &mut Draft<'_>, glob: String, source: &crate::config::tree::source::Source| {
            let there = left.iter().any(|item| text(item) == Some(&glob));
            if !there && meets(draft, &glob, boundary) {
                left.push(Item {
                    comment: draft.comments.copy(source),
                    value: glob.into(),
                });
            }
        };
    for glob in whole {
        add(draft, glob.value.clone(), &glob.source);
    }
    for unit in plan
        .units
        .iter()
        .filter(|unit| unit.kind == kind && unit.boundary == boundary.old)
    {
        for path in &unit.target.value.paths {
            if let Some(path_out) = path.value.strip_prefix('!') {
                add(draft, joined(&unit.root, path_out), &path.source);
            }
        }
    }
    left
}

/// Whether the glob names a file of the boundary, asked of the files when they are there.
fn meets(draft: &Draft<'_>, glob: &str, boundary: &Planned<'_>) -> bool {
    let glob = Globs::new([glob]);
    let mut mine = draft
        .old
        .paths
        .iter()
        .filter(|path| boundary.files.holds(path))
        .peekable();
    if mine.peek().is_some() {
        return mine.any(|path| glob.holds(path));
    }
    glob.may_meet(&boundary.files)
}
