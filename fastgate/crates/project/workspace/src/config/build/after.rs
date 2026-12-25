//! `after`: which check starts its tests once another one has ended. It is an order inside one run
//! and nothing else, so it stands in no pass.

use crate::config::de::closest;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::select::model::Rung;
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};

/// The most names that the fault of an unknown one lists.
const MOST_NAMED: usize = 10;

/// The checks that a config can name. A part of one is no check of its own.
type Checks<'a> = BTreeMap<&'a str, &'a TargetDef>;

/// The runs that each target waits for: the target it names, or each part of one that has parts. A
/// native check has no run, because the gate is done with those before the first test.
pub(super) fn of(
    file: &ProjectFile,
    faults: &mut Vec<Diagnostic>,
) -> BTreeMap<String, Vec<String>> {
    let mut after = BTreeMap::new();
    if file.target.values().all(|def| def.value.after.is_empty()) {
        return after;
    }
    let defs = || file.target.iter().map(|(name, def)| (name, &def.value));
    let parts = defs().flat_map(|(_, def)| def.parts.iter().flat_map(|parts| &parts.value));
    let parts: BTreeSet<&str> = parts.map(|part| part.value.as_str()).collect();
    let checks = defs().map(|(name, def)| (name.as_str(), def));
    let checks: Checks<'_> = checks.filter(|(name, _)| !parts.contains(name)).collect();
    faults.extend(wrong(file, &checks));
    faults.extend(circle(&checks));
    for (name, def) in defs().filter(|(_, def)| !def.after.is_empty()) {
        let first = def
            .after
            .iter()
            .filter_map(|at| checks.get_key_value(at.value.as_str()));
        after.insert(
            name.clone(),
            first.flat_map(|(name, def)| runs(name, def)).collect(),
        );
    }
    after
}

fn runs(name: &str, def: &TargetDef) -> Vec<String> {
    match &def.parts {
        Some(parts) => parts.value.iter().map(|part| part.value.clone()).collect(),
        None if def.runner.tool().is_some() => Vec::new(),
        None => vec![name.to_owned()],
    }
}

/// Each name that stands for no check, or for one that the gate comes to later.
fn wrong(file: &ProjectFile, checks: &Checks<'_>) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    for (name, def) in checks {
        for at in &def.after {
            let first = checks.get(at.value.as_str()).map(|first| first.rung);
            let why = match first.or_else(|| step(file, &at.value)) {
                None => unknown(&at.value, checks),
                Some(first) if def.rung.turn() < first.turn() => format!(
                    "a {} check runs before every {} check, so `{name}` can't wait for `{}`",
                    def.rung.name(),
                    first.name(),
                    at.value
                ),
                Some(_) => continue,
            };
            faults.push(at.diagnostic(&codes::config::BAD_VALUE, why));
        }
    }
    faults
}

/// The step of the gate that `name` stands for, such as `api.typecheck`. Boundaries can share the
/// check that does it, so none has this name.
fn step(file: &ProjectFile, name: &str) -> Option<Rung> {
    let (boundary, kind) = name.rsplit_once('.')?;
    let steps = [Rung::Lint, Rung::Format, Rung::Typecheck];
    let step = steps.into_iter().find(|step| step.name() == kind)?;
    file.boundary.contains_key(boundary).then_some(step)
}

fn unknown(name: &str, checks: &Checks<'_>) -> String {
    let known: Vec<String> = checks.keys().map(|&name| name.to_owned()).collect();
    let hint = match closest(name, known.iter().map(String::as_str)) {
        Some(near) => format!("did you mean `{near}`?"),
        None if known.len() > MOST_NAMED => {
            format!("there is: {}, …", known[..MOST_NAMED].join(", "))
        }
        None => format!("there is: {}", known.join(", ")),
    };
    format!("no check is called `{name}`; {hint}")
}

/// Checks that wait for each other in a circle can never start.
fn circle(checks: &Checks<'_>) -> Option<Diagnostic> {
    let mut settled = Vec::new();
    let circle = checks
        .keys()
        .find_map(|name| walk(checks, name, &mut Vec::new(), &mut settled))?;
    let mut after = checks.get(circle[0])?.after.iter();
    let at = after.find(|at| at.value == circle[1])?;
    let why = format!("these checks wait for each other: {}", circle.join(" → "));
    Some(at.diagnostic(&codes::config::BAD_VALUE, why))
}

fn walk<'a>(
    checks: &Checks<'a>,
    name: &'a str,
    way: &mut Vec<&'a str>,
    settled: &mut Vec<&'a str>,
) -> Option<Vec<&'a str>> {
    if let Some(start) = way.iter().position(|at| *at == name) {
        return Some(way[start..].iter().copied().chain([name]).collect());
    }
    let def: &'a TargetDef = checks.get(name).filter(|_| !settled.contains(&name))?;
    way.push(name);
    let mut after = def.after.iter();
    let circle = after.find_map(|next| walk(checks, &next.value, way, settled));
    way.pop();
    settled.push(name);
    circle
}
