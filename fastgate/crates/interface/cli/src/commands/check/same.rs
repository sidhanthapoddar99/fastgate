//! Test targets that run the same tests with the same settings, so a run of both runs each twice.

use fastgate_diag::{Diagnostic, codes::select::SAME_TESTS};
use fastgate_workspace::config::{Loaded, Run, RunKind};
use fastgate_workspace::select::SelectionKind;

/// One warning for each group of such targets that no `covered-by` settles.
pub(super) fn warnings(loaded: &Loaded) -> Vec<Diagnostic> {
    let mut groups: Vec<(&Run, Vec<&str>)> = Vec::new();
    for (name, run) in &loaded.config.runs {
        match groups
            .iter_mut()
            .find(|(first, _)| same(loaded, first, run))
        {
            Some((_, names)) => names.push(name),
            None => groups.push((run, vec![name])),
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, mut names)| {
            let all = names.clone();
            names.retain(|name| !settled(loaded, name, &all));
            // The one that most runs take stays, so it can stand for the others.
            names.sort_by_key(|name| match loaded.config.model.targets[*name].selection {
                _ if parent(loaded, name).is_some() => 0,
                SelectionKind::OptIn => 2,
                _ => 1,
            });
            let (first, others) = names.split_first().filter(|(_, rest)| !rest.is_empty())?;
            Some(warning(loaded, first, others))
        })
        .collect()
}

/// Whether two targets do the same work. How long each may take decides nothing about which tests
/// run, but another thread count can be why there are two.
fn same(loaded: &Loaded, one: &Run, other: &Run) -> bool {
    let folder = |run: &Run| run.cwd.clone().unwrap_or_else(|| loaded.root.clone());
    one.kind == other.kind
        && folder(one) == folder(other)
        && one.wrap == other.wrap
        && one.env == other.env
        && one.needs == other.needs
        && one.settings == other.settings
        && one.skips == other.skips
}

/// Whether the target gives way to another one of the group, or to the target that other one is a
/// part of.
fn settled(loaded: &Loaded, name: &str, group: &[&str]) -> bool {
    let covered_by = &loaded.config.model.targets[name].covered_by;
    let mut others = group.iter().filter(|other| **other != name);
    others.any(|other| {
        let holds = [Some(*other), parent(loaded, other)];
        covered_by.iter().any(|by| holds.contains(&Some(&by.name)))
    })
}

/// The target that runs this one as a part.
fn parent<'a>(loaded: &'a Loaded, part: &str) -> Option<&'a str> {
    let mut runs = loaded.config.runs.iter();
    let holds = |run: &Run| matches!(&run.kind, RunKind::Parts(parts) if parts.iter().any(|name| name == part));
    runs.find(|(_, run)| holds(run))
        .map(|(name, _)| name.as_str())
}

fn warning(loaded: &Loaded, first: &str, others: &[&str]) -> Diagnostic {
    let quoted: Vec<_> = others.iter().map(|name| format!("`{name}`")).collect();
    let (verb, them) = match others {
        [_] => ("runs", "both"),
        _ => ("run", "all of them"),
    };
    let quoted = quoted.join(", ");
    let parent = parent(loaded, first);
    let part = parent.map(|parent| format!(", a part of `{parent}`,"));
    let part = part.unwrap_or_default();
    let cause = format!(
        "{quoted} {verb} the same tests as `{first}`{part} with the same settings, so a run of {them} runs each test again"
    );
    let cover = parent.unwrap_or(first);
    Diagnostic::warning(&SAME_TESTS, cause)
        .at(loaded.config.model.targets[others[0]].source.clone())
        .note(format!(
            "add `covered-by = [\"{cover}\"]` to {quoted}, or remove it"
        ))
}
