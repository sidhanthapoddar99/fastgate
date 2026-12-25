//! The steps that do not say what they read. A pass counts every file that Git ignores for such a
//! step, but a file that Git lists only where the target's boundary or the step's `inputs` name it.

use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::Loaded;
use std::collections::{BTreeMap, BTreeSet};

/// The most targets a hint names before it counts the rest.
const SHOWN: usize = 3;

/// The steps and recipes without `reads` that run before `target`.
pub(super) fn unsaid(loaded: &Loaded, target: &str) -> Vec<String> {
    let mut names = Vec::new();
    for (name, prereq) in loaded.config.prerequisites(target) {
        if prereq.reads_unknown() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// Names each such step or recipe before a target whose boundary leaves out a file that Git lists.
pub(super) fn hints(loaded: &Loaded, tracked: &[String]) -> Vec<String> {
    let mut before = BTreeMap::<&str, BTreeSet<&str>>::new();
    let mut narrow = BTreeMap::<&str, bool>::new();
    for target in loaded.config.runs.keys() {
        for leaf in loaded.config.graph.leaves(target).unwrap_or_default() {
            let name = leaf.id.run_name();
            for (step, prereq) in loaded.config.prerequisites_for(name, &leaf.prepares) {
                if prereq.reads_unknown() {
                    let narrow = narrow.entry(name);
                    if *narrow.or_insert_with(|| leaves_out(loaded, name, tracked)) {
                        before.entry(step).or_default().insert(name);
                    }
                }
            }
        }
    }
    before.iter().map(|(step, all)| hint(step, all)).collect()
}

/// Whether a file that Git lists lies outside the boundaries of `target`.
fn leaves_out(loaded: &Loaded, target: &str, tracked: &[String]) -> bool {
    let target_of = loaded.project.target.get(target);
    target_of.is_some_and(|target| target.value.boundary.is_some())
        && Scope::new(&loaded.project, target)
            .is_ok_and(|scope| tracked.iter().any(|path| !scope.reaches(path)))
}

fn hint(step: &str, targets: &BTreeSet<&str>) -> String {
    let named = targets.iter().take(SHOWN).map(|name| format!("`{name}`"));
    let mut named: Vec<_> = named.collect();
    if targets.len() > SHOWN {
        named.push(format!("{} more", targets.len() - SHOWN));
    }
    let first = targets.first().copied().unwrap_or_default();
    format!(
        "the recipe `{step}` names no `reads`. If it reads a file that Git tracks outside the \
         boundary of {}, an edit to that file starts nothing again. Name what the recipe reads in \
         its `reads`. On Linux, `fastgate check --reads {first}` lists what the recipe and the \
         tests open there",
        named.join(", ")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_hint_names_a_few_targets_and_counts_the_rest() {
        let text = super::hint("schema", &["a", "b", "c", "d", "e"].into());
        assert!(text.contains("of `a`, `b`, `c`, 2 more, an edit"), "{text}");
        assert!(text.contains("--reads a`"), "{text}");
    }
}
