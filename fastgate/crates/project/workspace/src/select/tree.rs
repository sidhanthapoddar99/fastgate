//! Compare selection declarations with the tracked tree. Multiple boundaries can claim the same files.

use crate::select::compiled::Compiled;
use crate::select::matcher::written;
use crate::select::model::{Model, Pattern, Rule};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

/// What the tracked files say about the whole model.
struct Seen<'a> {
    /// The rules that matched a file, by their place.
    matched: BTreeSet<usize>,
    /// Each `reads` glob that matched a file: the target and the glob's index.
    read: BTreeSet<(&'a str, usize)>,
}

/// Every warning the tracked files give. `tracked` holds paths relative to the project root. `made`
/// says whether a glob of a target may match what is made for it before it runs.
pub fn check_tree(
    compiled: &Compiled,
    tracked: &[String],
    made: &dyn Fn(&str, &Pattern) -> bool,
) -> Vec<Diagnostic> {
    let model = compiled.model();
    let seen = Seen::measure(compiled, tracked);
    let rules = model.rules.iter().enumerate();
    let empty = rules.filter(|(index, _)| !seen.matched.contains(index));
    let mut out: Vec<_> = empty.map(|(_, rule)| empty_rule(rule)).collect();
    out.extend(unread_globs(model, &seen.read, made));
    out
}

impl<'a> Seen<'a> {
    fn measure(compiled: &'a Compiled, tracked: &'a [String]) -> Self {
        let mut seen = Seen {
            matched: BTreeSet::new(),
            read: BTreeSet::new(),
        };
        for path in tracked {
            seen.read.extend(compiled.read_hits(path));
            let hits = compiled.rules().hits(path);
            seen.matched.extend(hits.iter().map(|hit| hit.rule));
        }
        seen
    }
}

/// One warning per `reads` glob no tracked file matched and nothing `made` can match, at the glob.
fn unread_globs(
    model: &Model,
    read: &BTreeSet<(&str, usize)>,
    made: &dyn Fn(&str, &Pattern) -> bool,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (name, target) in &model.targets {
        for (i, pattern) in target.reads.iter().enumerate() {
            if pattern.glob.starts_with('!') {
                continue;
            }
            if !read.contains(&(name.as_str(), i)) && !made(name, pattern) {
                out.push(
                    Diagnostic::warning(
                        &codes::select::READS_MATCHES_NOTHING,
                        format!(
                            "the `reads` glob `{}` of target `{name}` matches no tracked file",
                            pattern.glob
                        ),
                    )
                    .about(format!("{name}, {}", pattern.glob))
                    .at(pattern.source.clone()),
                );
            }
        }
    }
    out
}

fn empty_rule(rule: &Rule) -> Diagnostic {
    let paths = (0..rule.paths.len()).map(|at| &*written(&rule.paths, at).glob);
    let mut globs: Vec<&str> = paths.collect();
    globs.dedup();
    let (name, globs) = (&rule.boundary, globs.join(", "));
    Diagnostic::warning(
        &codes::select::RULE_MATCHES_NOTHING,
        format!("boundary `{name}` ({globs}) matches no tracked file"),
    )
    .about(format!("boundary {name}"))
    .at(rule.source.clone())
}
