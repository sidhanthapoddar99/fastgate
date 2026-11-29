//! The rules measured against the tracked files: a rule that matches none, a rule that matches some
//! but never wins, and a file no rule matches. Each is a warning, because the rules still select
//! safely; two `owns` matching one file is an error, as it is in selection.

use crate::compiled::Compiled;
use crate::model::{Model, RuleOrigin};
use fast_gate_diag::{Diagnostic, Location, codes};
use std::collections::BTreeMap;

/// What the tracked files say about one rule.
#[derive(Debug, Clone, Default)]
struct RuleUse<'a> {
    matched: usize,
    won: usize,
    /// A file this rule matched that an earlier rule took, and that rule's index.
    lost_to: Option<(&'a str, usize)>,
}

/// Every warning and error the tracked files give. `tracked` holds paths relative to the project
/// root.
pub fn check_tree(compiled: &Compiled, tracked: &[String]) -> Vec<Diagnostic> {
    let model = compiled.model();
    let mut uses: Vec<RuleUse<'_>> = vec![RuleUse::default(); model.rules.len()];
    let mut unowned = Vec::new();
    // Every pair of `owns` rules that match one file, earlier rule first: the count and an example.
    let mut overlaps: BTreeMap<(usize, usize), (&str, usize)> = BTreeMap::new();
    for path in tracked {
        let hits = compiled.rules().hits(path);
        let Some(first) = hits.first() else {
            unowned.push(path.as_str());
            continue;
        };
        uses[first.rule].won += 1;
        for hit in &hits {
            let u = &mut uses[hit.rule];
            u.matched += 1;
            if hit.rule != first.rule && u.lost_to.is_none() {
                u.lost_to = Some((path, first.rule));
            }
        }
        let owns: Vec<usize> = hits
            .iter()
            .map(|h| h.rule)
            .filter(|r| is_owns(model, *r))
            .collect();
        for (i, a) in owns.iter().enumerate() {
            for b in &owns[i + 1..] {
                overlaps.entry((*a, *b)).or_insert((path, 0)).1 += 1;
            }
        }
    }
    let mut out: Vec<Diagnostic> = overlaps
        .into_iter()
        .map(|((first, other), (path, count))| overlap(model, first, other, path, count))
        .collect();
    for (index, u) in uses.iter().enumerate() {
        out.extend(rule_warning(model, index, u));
    }
    out.extend(unowned.into_iter().map(|path| {
        Diagnostic::warning(
            &codes::select::FILE_UNOWNED,
            format!("`{path}` matches no rule, so a change to it runs every default target"),
        )
        .at(Location::file(path))
    }));
    out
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
