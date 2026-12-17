//! Test targets that run the same tests with the same settings, so a run of both runs each twice.

use fastgate_diag::{Diagnostic, codes::select::SAME_TESTS};
use fastgate_workspace::config::{Loaded, Run};
use fastgate_workspace::select::covered;

/// One warning for each group of such targets that no `covered-by` settles.
pub(super) fn warnings(loaded: &Loaded) -> Vec<Diagnostic> {
    let mut groups: Vec<(&Run, Vec<String>)> = Vec::new();
    for (name, run) in &loaded.config.runs {
        match groups
            .iter_mut()
            .find(|(first, _)| same(loaded, first, run))
        {
            Some((_, names)) => names.push(name.clone()),
            None => groups.push((run, vec![name.clone()])),
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, mut names)| {
            let settled = covered(&loaded.config.model, &names, &|_| false);
            names.retain(|name| !settled.contains_key(name));
            let (first, others) = names.split_first().filter(|(_, rest)| !rest.is_empty())?;
            Some(warning(loaded, first, others))
        })
        .collect()
}

/// Whether two targets do the same work. How long each may take and how many threads it may use
/// decide nothing about which tests run, but another thread count can be why there are two.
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

fn warning(loaded: &Loaded, first: &str, others: &[String]) -> Diagnostic {
    let quoted: Vec<_> = others.iter().map(|name| format!("`{name}`")).collect();
    let (verb, them) = match others {
        [_] => ("runs", "both"),
        _ => ("run", "all of them"),
    };
    let quoted = quoted.join(", ");
    let cause = format!(
        "{quoted} {verb} the same tests as `{first}` with the same settings, so a run of {them} runs each test again"
    );
    let source = loaded.config.model.targets[&others[0]].source.clone();
    Diagnostic::warning(&SAME_TESTS, cause)
        .at(source)
        .note(format!(
            "add `covered-by = [\"{first}\"]` to {quoted}, or remove it"
        ))
}
