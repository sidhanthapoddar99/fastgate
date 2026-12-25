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
/// `gate.without-paths` leaves unchecked on purpose.
pub(super) struct Decision {
    pub(super) uncovered: Option<Diagnostic>,
    pub(super) credited: BTreeMap<String, Vec<String>>,
    pub(super) waived: Vec<Waived>,
}

/// A changed source that a person left out of the rung, and the glob that says so.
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
    credit: &[&UnitResult],
) -> Decision {
    let own: Vec<_> = results.iter().map(|unit| Claim::of(loaded, unit)).collect();
    let carried: Vec<_> = credit.iter().map(|unit| Claim::of(loaded, unit)).collect();
    let all = [own.as_slice(), carried.as_slice()].concat();
    let mut credited = BTreeMap::<String, Vec<String>>::new();
    let mut waived = Vec::new();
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
                waived.push(Waived {
                    path: path.clone(),
                    rule: glob.glob.clone(),
                });
            }
        } else {
            owed.push(path.clone());
        }
    }
    let mut uncovered = rule(pick.kind, &owed, &all);
    if pick.borrows_whole() {
        let passed = carried
            .iter()
            .filter(|claim| claim.status == Status::Passed);
        credited.extend(passed.map(|claim| (claim.name.to_owned(), Vec::new())));
        if credited.is_empty() {
            uncovered = Some(Diagnostic::error(
                &lint::NO_CHECK_CONFIG,
                format!(
                    "the config has no {} unit, and no unit that ran on another rung of this gate \
                     answers for it",
                    pick.kind.label()
                ),
            ));
        }
    }
    Decision {
        uncovered,
        credited,
        waived,
    }
}

/// One line for what a rung left unchecked on purpose, or nothing when it left nothing out.
/// Names and paths print on one line.
pub(in crate::commands) fn waived_text(kind: &str, waived: &[Waived]) -> String {
    use crate::runview::verdict::single_line;
    const SHOWN: usize = 3;
    if waived.is_empty() {
        return String::new();
    }
    let shown: Vec<_> = (waived.iter().take(SHOWN))
        .map(|w| format!("{} via {}", single_line(&w.path), single_line(&w.rule)))
        .collect();
    let mut what = shown.join(", ");
    if waived.len() > SHOWN {
        what.push_str(&format!(" and {} more", waived.len() - SHOWN));
    }
    format!(
        "  {kind} · intentionally unchecked {} ({what})\n",
        waived.len()
    )
}

/// One line per unit of another rung that a lone command ran, because it does this rung's work too.
pub(super) fn stand_in_text(kind: Kind, loaded: &Loaded, results: &[UnitResult]) -> String {
    use crate::runview::verdict::single_line;
    let names = results.iter().map(UnitResult::name);
    names
        .filter(|name| lends(loaded, name, kind))
        .map(|name| format!("  `{}` does the {} too\n", single_line(name), kind.name()))
        .collect()
}

/// One line per borrowed unit: what the rung took from it. Names and paths print on one line.
pub(in crate::commands) fn credit_text(
    kind: &str,
    credited: &BTreeMap<String, Vec<String>>,
) -> String {
    use crate::runview::verdict::single_line;
    use std::fmt::Write as _;
    const SHOWN: usize = 3;
    let mut text = String::new();
    for (unit, paths) in credited {
        let mut what = match paths.len() {
            0 => "every module it checked".to_owned(),
            _ => {
                let shown: Vec<_> = paths.iter().take(SHOWN).map(|p| single_line(p)).collect();
                shown.join(", ")
            }
        };
        if paths.len() > SHOWN {
            let _ = write!(what, " and {} more", paths.len() - SHOWN);
        }
        let unit = single_line(unit);
        let _ = writeln!(text, "  {kind} took `{unit}`'s pass for {what}");
    }
    text
}
