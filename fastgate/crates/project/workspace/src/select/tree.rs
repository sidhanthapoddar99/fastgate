//! Compare selection declarations with the tracked tree. Multiple boundaries can claim the same files.

use crate::select::compiled::Compiled;
use crate::select::matcher::written;
use crate::select::model::{Model, Pattern, RuleAction, RuleOrigin, SelectionKind};
use crate::select::reach::reach;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

/// What the tracked files say about one rule.
#[derive(Debug, Clone, Default)]
struct RuleUse<'a> {
    matched: usize,
    won: usize,
    /// A file this rule matched that an earlier rule took, and that rule's index.
    lost_to: Option<(&'a str, usize)>,
}

/// What the tracked files say about the whole model.
struct Seen<'a> {
    uses: Vec<RuleUse<'a>>,
    /// Each `reads` glob that matched a file: the target and the glob's index.
    read: BTreeSet<(&'a str, usize)>,
}

/// Every warning and error the tracked files give. `tracked` holds paths relative to the project
/// root. `made` says whether a glob of a target may match what is made for it before it runs.
pub fn check_tree(
    compiled: &Compiled,
    tracked: &[String],
    made: &dyn Fn(&str, &Pattern) -> bool,
) -> Vec<Diagnostic> {
    let model = compiled.model();
    let seen = Seen::measure(compiled, tracked);
    let mut out = Vec::new();
    for (index, u) in seen.uses.iter().enumerate() {
        out.extend(rule_warning(model, index, u));
    }
    out.extend(unread_globs(model, &seen.read, made));
    out.extend(owners_reaching_nothing(model));
    out
}

impl<'a> Seen<'a> {
    fn measure(compiled: &'a Compiled, tracked: &'a [String]) -> Self {
        let mut seen = Seen {
            uses: vec![RuleUse::default(); compiled.model().rules.len()],
            read: BTreeSet::new(),
        };
        for path in tracked {
            seen.read.extend(compiled.read_hits(path));
            seen.record(compiled, path);
        }
        seen
    }

    /// Record matches independently for overlapping boundaries.
    fn record(&mut self, compiled: &Compiled, path: &'a str) {
        let hits = compiled.rules().hits(path);
        let Some(first) = hits.first() else {
            return;
        };
        self.uses[first.rule].won += 1;
        for hit in &hits {
            let u = &mut self.uses[hit.rule];
            u.matched += 1;
            if hit.rule != first.rule && u.lost_to.is_none() {
                u.lost_to = Some((path, first.rule));
            }
        }
        for hit in hits.iter().skip(1) {
            if matches!(
                compiled.model().rules[hit.rule].origin,
                RuleOrigin::Boundary { .. }
            ) {
                self.uses[hit.rule].won += 1;
            }
        }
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
            if !read.contains(&(name.as_str(), i)) && !made(name, pattern) {
                out.push(
                    Diagnostic::warning(
                        &codes::select::READS_MATCHES_NOTHING,
                        format!(
                            "the `reads` glob `{}` of target `{name}` matches no tracked file",
                            pattern.glob
                        ),
                    )
                    .at(pattern.source.clone()),
                );
            }
        }
    }
    out
}

fn rule_name(model: &Model, index: usize) -> String {
    let rule = &model.rules[index];
    let paths = (0..rule.paths.len()).map(|at| &*written(&rule.paths, at).glob);
    let mut globs: Vec<&str> = paths.collect();
    globs.dedup();
    match &rule.origin {
        RuleOrigin::Explicit => format!("rule {index} ({})", globs.join(", ")),
        RuleOrigin::Boundary { name, .. } => {
            format!("boundary `{name}` ({})", globs.join(", "))
        }
    }
}

fn rule_warning(model: &Model, index: usize, u: &RuleUse<'_>) -> Option<Diagnostic> {
    let at = model.rules[index].source.clone();
    if u.matched == 0 {
        return Some(
            Diagnostic::warning(
                &codes::select::RULE_MATCHES_NOTHING,
                format!("{} matches no tracked file", rule_name(model, index)),
            )
            .at(at),
        );
    }
    if u.won > 0 {
        return None;
    }
    let mut d = Diagnostic::warning(
        &codes::select::RULE_NEVER_WINS,
        format!(
            "{} matches {} tracked file(s) but an earlier rule takes each one",
            rule_name(model, index),
            u.matched
        ),
    )
    .at(at);
    if let Some((path, winner)) = u.lost_to {
        d = d.note(format!("`{path}` is taken by {}", rule_name(model, winner)));
    }
    Some(d)
}

/// One warning per owner whose `reaches` and `selects` find no default or affected target, at the
/// first rule that names it. Boundaries may own shared inputs without any test target.
fn owners_reaching_nothing(model: &Model) -> Vec<Diagnostic> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for rule in &model.rules {
        let RuleAction::Owner(owner) = &rule.action else {
            continue;
        };
        if matches!(rule.origin, RuleOrigin::Boundary { .. }) || !seen.insert(owner.as_str()) {
            continue;
        }
        let r = reach(model, owner);
        let selectable = r.followed.keys().chain(r.direct.keys()).any(|name| {
            model
                .targets
                .get(name)
                .is_some_and(|t| t.selection != SelectionKind::OptIn)
        });
        if !selectable {
            out.push(
                Diagnostic::warning(
                    &codes::select::OWNER_REACHES_NOTHING,
                    format!("`{owner}` reaches no default or affected target, so a change to its paths selects nothing"),
                )
                .at(rule.source.clone()),
            );
        }
    }
    out
}
