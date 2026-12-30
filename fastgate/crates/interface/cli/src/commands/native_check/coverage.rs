use super::{Kind, no_tool, pick::Pick};
use crate::frame::spec::Failure;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::tools::js;
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::check::{Language, Tool};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::select::{Fate, Rung, SelectionKind, trace};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;
mod text;

pub(super) use text::stand_in_text;
pub(in crate::commands) use text::{credit_text, waived_text};

pub(super) fn required(
    kind: Kind,
    loaded: &Loaded,
    changed: &BTreeSet<String>,
    present: &[String],
) -> Result<Vec<String>, Failure> {
    let mut required = Vec::new();
    for path in present.iter().filter(|path| changed.contains(*path)) {
        // A declared reader still counts when the owner ignores the file. A checker owes a report
        // only for source it is meant to check, and checkers leave vendored, built and generated
        // trees out by their own defaults, so the whole built-in list applies here even to a file
        // Git tracks.
        let source = trace(&loaded.compiled, path, Tracking::Untracked)?;
        if (matches!(source.fate, Fate::Owned { .. }) || !source.readers.is_empty())
            && needs_check(kind, loaded, path)?
        {
            required.push(path.clone());
        }
    }
    required.sort();
    required.dedup();
    Ok(required)
}

pub(super) fn needs_check(kind: Kind, loaded: &Loaded, path: &str) -> Result<bool, Failure> {
    match Language::of_path(path) {
        Some(Language::Rust | Language::Python) => Ok(true),
        Some(Language::TypeScript) => Ok(kind == Kind::Lint
            || ![".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|ending| path.ends_with(ending))),
        Some(Language::JavaScript) if kind == Kind::Typecheck => {
            let units = loaded
                .config
                .checks
                .iter()
                .filter(|(name, _)| {
                    loaded.config.model.targets[*name].selection != SelectionKind::OptIn
                })
                .map(|(_, check)| &check.unit)
                .filter(|unit| unit.tool.checks_typescript() && unit.from_root(path).is_some());
            js::configs::javascript_typecheck(&loaded.root, path, units).map_err(|why| {
                Diagnostic::error(&lint::UNCOVERED_SOURCE, format!("{path}: {why}")).into()
            })
        }
        Some(Language::JavaScript) => Ok(true),
        None => Ok(false),
    }
}

/// Whether the automatic unit `name`, configured on a rung other than the one `kind` checks, also
/// proves the files it checked for that rung, as a lint Clippy pass proves them for typecheck.
pub(in crate::commands) fn lends(loaded: &Loaded, name: &str, kind: Kind) -> bool {
    let (Some(target), Some(check)) = (
        loaded.config.model.targets.get(name),
        loaded.config.checks.get(name),
    ) else {
        return false;
    };
    !kind.rungs().contains(&target.rung)
        && target.selection != SelectionKind::OptIn
        && check.unit.tool.answers(target.rung, kind.unit_rung())
}

/// Whether a rung of the gate that `gate.without` keeps has a unit that lends to `kind`, so the
/// gate can plan `kind`'s rung with no unit of its own. A lone `fastgate lint` or `typecheck` never
/// borrows, because no other rung runs before it.
pub(in crate::commands) fn has_lender(kind: Kind, loaded: &Loaded) -> bool {
    loaded.config.checks.keys().any(|name| {
        let rung = loaded.config.model.targets[name].rung;
        let kept = [GateRung::Lint, GateRung::Typecheck]
            .into_iter()
            .find(|gate| gate.units().contains(&rung))
            .is_some_and(|gate| !loaded.config.leaves_out(gate));
        kept && lends(loaded, name, kind)
    })
}

/// One unit's standing under the gate's coverage rule: the rung it ran on, the tool that ran, its
/// verdict, and the source paths its checker positively reported checking.
#[derive(Clone, Copy)]
pub(in crate::commands) struct Claim<'a> {
    pub(in crate::commands) name: &'a str,
    pub(in crate::commands) rung: Rung,
    pub(in crate::commands) tool: Tool,
    pub(in crate::commands) status: Status,
    pub(in crate::commands) covered: &'a BTreeSet<String>,
}

impl<'a> Claim<'a> {
    pub(in crate::commands) fn of(loaded: &Loaded, unit: &'a UnitResult) -> Self {
        Self {
            name: unit.name(),
            rung: loaded.config.model.targets[unit.name()].rung,
            tool: loaded.config.checks[unit.name()].unit.tool,
            status: unit.status(),
            covered: unit.covered_paths(),
        }
    }

    /// Whether this claim proves `path` for the rung that `kind` checks.
    fn proves(&self, kind: Kind, path: &str) -> bool {
        self.status == Status::Passed && self.checked(kind, path)
    }

    /// Whether this claim's checker reported checking `path` for the rung that `kind` checks,
    /// whatever it found there.
    fn checked(&self, kind: Kind, path: &str) -> bool {
        self.tool.answers(self.rung, kind.unit_rung()) && self.covered.contains(path)
    }
}

/// The gate's coverage rule, the one copy every caller applies. Each changed gate source must be
/// covered by a passing unit whose tool answers for the rung that `kind` checks, so a formatter
/// never supplies lint coverage. A failed unit already fails the rung, so no coverage diagnostic is
/// added then.
fn rule(kind: Kind, sources: &[String], claims: &[Claim<'_>]) -> Option<Diagnostic> {
    if claims.iter().any(|claim| claim.status == Status::Failed) {
        return None;
    }
    let missing: Vec<_> = sources
        .iter()
        .filter(|path| !claims.iter().any(|claim| claim.proves(kind, path)))
        .collect();
    (!missing.is_empty()).then(|| {
        let mut diagnostic = Diagnostic::error(
            &lint::UNCOVERED_SOURCE,
            format!(
                "{} did not cover {} changed source path(s)",
                kind.name(),
                missing.len()
            ),
        );
        diagnostic.notes.extend(missing.into_iter().cloned());
        diagnostic
    })
}

/// What a rung's coverage came to: the diagnostic for what nothing proved, each borrowed unit
/// with the changed sources that only it proved, and the changed sources no unit checked that
/// the config leaves unchecked on purpose.
pub(super) struct Decision {
    pub(super) uncovered: Option<Diagnostic>,
    pub(super) credited: BTreeMap<String, Vec<String>>,
    pub(super) waived: Waivers,
}

/// Only the first few names travel with the rung, even for a whole generated folder.
pub(super) struct Waivers {
    pub(super) shown: Vec<Waived>,
    pub(super) count: usize,
}

impl Waivers {
    fn of(paths: BTreeMap<&str, &str>) -> Self {
        let count = paths.len();
        let shown = paths
            .into_iter()
            .take(100)
            .map(|(path, rule)| Waived {
                path: path.to_owned(),
                rule: rule.to_owned(),
            })
            .collect();
        Self { shown, count }
    }
}

/// A file left out of the rung, with the glob or tool that left it out.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::commands) struct Waived {
    pub(in crate::commands) path: String,
    pub(in crate::commands) rule: String,
}

/// The rule over a worker's fresh and reused results, each on its configured rung, and the
/// verified passes this gate carried from another rung. A rung with no unit of its own in a whole
/// run has no changed sources to prove, so only a carried pass speaks for it, and without one it
/// could not run.
pub(super) fn decide(
    loaded: &Loaded,
    pick: &Pick,
    results: &[UnitResult],
    (credit, unmet_lenders): (&[&UnitResult], &[String]),
) -> Decision {
    let own: Vec<_> = results.iter().map(|unit| Claim::of(loaded, unit)).collect();
    let carried: Vec<_> = credit.iter().map(|unit| Claim::of(loaded, unit)).collect();
    let all = [own.as_slice(), carried.as_slice()].concat();
    let mut credited = BTreeMap::<String, Vec<String>>::new();
    let mut waived = BTreeMap::new();
    let mut owed = Vec::new();
    let without = &loaded.config.gate_without_paths;
    for path in &pick.gate_sources {
        if own.iter().any(|claim| claim.proves(pick.kind, path)) {
            owed.push(path.clone());
        } else if let Some(claim) = carried.iter().find(|claim| claim.proves(pick.kind, path)) {
            credited
                .entry(claim.name.to_owned())
                .or_default()
                .push(path.clone());
            owed.push(path.clone());
        } else if let Some(glob) = without
            .waives(pick.kind.gate_rung(), path)
            .filter(|_| !all.iter().any(|claim| claim.checked(pick.kind, path)))
        {
            // What nobody wrote is not on purpose. The gate and a lone check say it on their own.
            if !no_tool::explains(loaded, pick.kind, path, glob) {
                waived.insert(path.as_str(), glob.glob.as_str());
            }
        } else {
            owed.push(path.clone());
        }
    }
    let mut uncovered = rule(pick.kind, &owed, &all);
    if pick.borrows_whole()
        && let Some(fault) = borrow_whole(pick.kind, &carried, unmet_lenders, &mut credited)
    {
        uncovered = Some(fault);
    }
    add_omissions(&mut waived, results, &all, &pick.gate_sources);
    Decision {
        uncovered,
        credited,
        waived: Waivers::of(waived),
    }
}

/// A changed source already has its answer above, including any missing proof.
/// For the rest, any reader on this rung counts, even a formatter.
fn add_omissions<'a>(
    waived: &mut BTreeMap<&'a str, &'a str>,
    results: &'a [UnitResult],
    claims: &[Claim<'_>],
    changed: &[String],
) {
    for (unit, claim) in results.iter().zip(claims) {
        if unit.status() == Status::NotRun {
            continue;
        }
        for path in fastgate_lint::run::by_file::omissions(claim.tool, unit) {
            if changed.binary_search(path).is_err()
                && !claims.iter().any(|other| other.covered.contains(path))
            {
                waived.entry(path).or_insert(unit.tool());
            }
        }
    }
}

/// Whole-rung credit from another rung, or the diagnostic when no pass could be borrowed.
fn borrow_whole(
    kind: Kind,
    carried: &[Claim<'_>],
    unmet_lenders: &[String],
    credited: &mut BTreeMap<String, Vec<String>>,
) -> Option<Diagnostic> {
    let passed = carried
        .iter()
        .filter(|claim| claim.status == Status::Passed);
    credited.extend(passed.map(|claim| (claim.name.to_owned(), Vec::new())));
    if !unmet_lenders.is_empty() {
        return Some(Diagnostic::error(
            &lint::UNCOVERED_SOURCE,
            format!(
                "{} could not borrow a pass from {}, which did not pass on the lint rung",
                kind.label(),
                unmet_lenders.join(", ")
            ),
        ));
    }
    credited.is_empty().then(|| {
        Diagnostic::error(
            &lint::NO_CHECK_CONFIG,
            format!(
                "the config has no {} check, and no check that ran on another rung of this gate \
                 answers for it",
                kind.label()
            ),
        )
    })
}
