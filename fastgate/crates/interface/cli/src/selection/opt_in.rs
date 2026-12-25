//! The targets a plan leaves out because they run only by name.

use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Rung, SelectionKind, Target};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write;

/// How many the text names. `--json` lists every one.
const SHOWN: usize = 8;
/// The longest description in the text, in characters.
const DESCRIPTION: usize = 80;

pub(crate) struct LeftOut<'a> {
    name: &'a str,
    description: Option<&'a str>,
}

/// The opt-in targets of `rung` that a run of `planned` leaves out.
pub(crate) fn left_out<'a: 'p, 'p>(
    loaded: &'a Loaded,
    planned: impl Iterator<Item = &'p str>,
    rung: Rung,
) -> Vec<LeftOut<'a>> {
    let left = by_name_alone(loaded, planned).into_iter();
    let left = left.filter(|(_, target)| target.rung == rung);
    left.map(|(name, target)| LeftOut {
        name,
        description: target.description.as_deref(),
    })
    .collect()
}

/// The opt-in targets that a run of `planned` leaves out. A part of a target that others select is
/// not one of them, because it runs with that target.
pub(crate) fn by_name_alone<'a: 'p, 'p>(
    loaded: &'a Loaded,
    planned: impl Iterator<Item = &'p str>,
) -> Vec<(&'a String, &'a Target)> {
    let targets = &loaded.config.model.targets;
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    let others = targets
        .iter()
        .filter(|(_, target)| target.selection != SelectionKind::OptIn);
    for name in planned.chain(others.map(|(name, _)| name.as_str())) {
        let parts = loaded.config.execution_names(name);
        reached.extend(parts.filter_map(|part| Some(targets.get_key_value(part)?.0.as_str())));
    }
    let left = targets.iter().filter(|(name, target)| {
        target.selection == SelectionKind::OptIn && !reached.contains(name.as_str())
    });
    left.collect()
}

/// `rung` is the word `--rung` took, so the command named for the whole list plans the same rung.
pub(crate) fn text(left_out: &[LeftOut<'_>], rung: &str) -> String {
    let mut out = String::new();
    if left_out.is_empty() {
        return out;
    }
    let how = match rung {
        "test" => "by name or with `fastgate run --all`",
        _ => "by name",
    };
    let n = left_out.len();
    let _ = writeln!(out, "\n{n} with `when: asked`, run only {how}:");
    for target in left_out.iter().take(SHOWN) {
        let line = format!("  {:<28} {}", target.name, short(target.description));
        let _ = writeln!(out, "{}", line.trim_end());
    }
    if let Some(more) = left_out.len().checked_sub(SHOWN).filter(|more| *more > 0) {
        let rung = match rung {
            "test" => String::new(),
            other => format!(" --rung {other}"),
        };
        let _ = writeln!(
            out,
            "  and {more} more; `fastgate plan{rung} --json` lists every one under `opt_in`"
        );
    }
    out
}

pub(crate) fn json(left_out: &[LeftOut<'_>]) -> Value {
    let entry =
        |target: &LeftOut<'_>| json!({ "name": target.name, "description": target.description });
    left_out.iter().map(entry).collect()
}

/// The first line of a description, cut to its longest length.
fn short(description: Option<&str>) -> String {
    let line = description.and_then(|text| text.trim().lines().next());
    let line = line.unwrap_or_default();
    match line.char_indices().nth(DESCRIPTION) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}
