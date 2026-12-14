//! The rules measured against the tracked files: a rule that matches none, a rule that matches some
//! but never wins, a `reads` glob that matches none, and the files no rule matches, grouped by top
//! folder. Each is a warning, because the rules still select safely; two `owns` matching one file is
//! an error, as it is in selection. A config with no `[[rule]]` runs everything for such a file on
//! purpose, so it gets one line of advice and no warning. An owner that reaches no selectable target is a warning found
//! from the model alone.

use crate::select::compiled::Compiled;
use crate::select::model::{Model, RuleAction, RuleOrigin, SelectionKind};
use crate::select::reach::reach;
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::{BTreeMap, BTreeSet};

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
    unowned: Vec<&'a str>,
    /// Every pair of `owns` rules that match one file, earlier rule first: an example and the count.
    overlaps: BTreeMap<(usize, usize), (&'a str, usize)>,
    /// Each `reads` glob that matched a file: the target and the glob's index.
    read: BTreeSet<(&'a str, usize)>,
}

/// Every warning and error the tracked files give. `tracked` holds paths relative to the project
/// root.
pub fn check_tree(compiled: &Compiled, tracked: &[String]) -> Vec<Diagnostic> {
    let model = compiled.model();
    let seen = Seen::measure(compiled, tracked);
    let mut out: Vec<Diagnostic> = seen
        .overlaps
        .iter()
        .map(|((first, other), (path, count))| overlap(model, *first, *other, path, *count))
        .collect();
    for (index, u) in seen.uses.iter().enumerate() {
        out.extend(rule_warning(model, index, u));
    }
    out.extend(unread_globs(model, &seen.read));
    out.extend(owners_reaching_nothing(model));
    if has_rules(model) {
        out.extend(unowned_by_folder(&seen.unowned));
    }
    out
}

/// The advice for a config that writes no `[[rule]]`: how many tracked files select every target.
pub fn without_rules(compiled: &Compiled, tracked: &[String]) -> Option<String> {
    let free = tracked
        .iter()
        .filter(|path| compiled.rules().first(path).is_none())
        .count();
    (free > 0 && !has_rules(compiled.model())).then(|| {
        format!(
            "a change to {free} of the {} tracked files runs every default target, because no rule matches \
             them; a `[[rule]]` with `paths` and `ignore = true` leaves out files no test reads",
            tracked.len()
        )
    })
}

fn has_rules(model: &Model) -> bool {
    model
        .rules
        .iter()
        .any(|rule| matches!(rule.origin, RuleOrigin::Explicit))
}

impl<'a> Seen<'a> {
    fn measure(compiled: &'a Compiled, tracked: &'a [String]) -> Self {
        let mut seen = Seen {
            uses: vec![RuleUse::default(); compiled.model().rules.len()],
            unowned: Vec::new(),
            overlaps: BTreeMap::new(),
            read: BTreeSet::new(),
        };
        for path in tracked {
            seen.read.extend(compiled.read_hits(path));
            seen.record(compiled, path);
        }
        seen
    }

    /// One file's rule hits: who won, who lost to whom, and which `owns` rules overlap on it.
    fn record(&mut self, compiled: &Compiled, path: &'a str) {
        let hits = compiled.rules().hits(path);
        let Some(first) = hits.first() else {
            self.unowned.push(path);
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
        let model = compiled.model();
        let owns: Vec<usize> = hits
            .iter()
            .map(|h| h.rule)
            .filter(|r| is_owns(model, *r))
            .collect();
        for (i, a) in owns.iter().enumerate() {
            for b in &owns[i + 1..] {
                self.overlaps.entry((*a, *b)).or_insert((path, 0)).1 += 1;
            }
        }
    }
}

/// One warning per `reads` glob no tracked file matched, at the glob.
fn unread_globs(model: &Model, read: &BTreeSet<(&str, usize)>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (name, target) in &model.targets {
        for (i, pattern) in target.reads.iter().enumerate() {
            if !read.contains(&(name.as_str(), i)) {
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

/// The files no rule matches, one warning per top folder with a count and an example, so a
/// project with few rules gets a few lines, not one per file. A lone file is named alone.
fn unowned_by_folder(unowned: &[&str]) -> Vec<Diagnostic> {
    let mut folders: BTreeMap<Option<&str>, Vec<&str>> = BTreeMap::new();
    for path in unowned {
        let top = path.split_once('/').map(|(top, _)| top);
        folders.entry(top).or_default().push(path);
    }
    folders
        .into_iter()
        .map(|(top, paths)| {
            let example = paths[0];
            let message = match (paths.len(), top) {
                (1, _) => format!(
                    "`{example}` matches no rule, so a change to it runs every default target"
                ),
                (n, Some(top)) => format!(
                    "{n} tracked files under `{top}/` match no rule, such as `{example}`, so a change to one runs every default target"
                ),
                (n, None) => format!(
                    "{n} tracked files at the project root match no rule, such as `{example}`, so a change to one runs every default target"
                ),
            };
            Diagnostic::warning(&codes::select::FILE_UNOWNED, message)
            .at(Location::file(example))
        })
        .collect()
}

fn is_owns(model: &Model, rule: usize) -> bool {
    matches!(model.rules[rule].origin, RuleOrigin::Owns { .. })
}

fn overlap(model: &Model, first: usize, other: usize, path: &str, count: usize) -> Diagnostic {
    Diagnostic::error(
        &codes::select::OWNS_OVERLAP,
        format!(
            "{} and {} both match {count} tracked file(s)",
            rule_name(model, first),
            rule_name(model, other)
        ),
    )
    .at(model.rules[first].source.clone())
    .note(format!("such as `{path}`"))
    .note("write a `[[rule]]` for those paths, which comes before every `owns`")
}

fn rule_name(model: &Model, index: usize) -> String {
    let rule = &model.rules[index];
    let globs: Vec<&str> = rule.paths.iter().map(|p| p.glob.as_str()).collect();
    match &rule.origin {
        RuleOrigin::Explicit => format!("rule {index} ({})", globs.join(", ")),
        RuleOrigin::Owns { target } => {
            format!(
                "rule {index}, the `owns` of `{target}` ({})",
                globs.join(", ")
            )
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
/// first rule that names it: a change to its paths always falls back to every default target.
fn owners_reaching_nothing(model: &Model) -> Vec<Diagnostic> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for rule in &model.rules {
        let RuleAction::Owner(owner) = &rule.action else {
            continue;
        };
        if !seen.insert(owner.as_str()) {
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
                    format!("`{owner}` reaches no default or affected target, so a change to its paths runs every default target"),
                )
                .at(rule.source.clone()),
            );
        }
    }
    out
}
