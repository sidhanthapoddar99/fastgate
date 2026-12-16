use super::{Kind, pick::Pick};
use crate::frame::spec::Failure;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::tools::js;
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Fate, Rung, trace};
use std::collections::BTreeSet;
use std::path::Path;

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

fn needs_check(kind: Kind, loaded: &Loaded, path: &str) -> Result<bool, Failure> {
    match Path::new(path).extension().and_then(|ext| ext.to_str()) {
        Some("rs" | "py" | "pyi" | "pyw") => Ok(true),
        Some("ts" | "tsx" | "mts" | "cts") => Ok(kind == Kind::Lint
            || ![".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|ending| path.ends_with(ending))),
        Some("js" | "jsx" | "mjs" | "cjs") if kind == Kind::Typecheck => {
            let units = loaded
                .config
                .checks
                .iter()
                .filter(|(name, _)| {
                    loaded.config.model.targets[*name].selection
                        != fastgate_workspace::select::SelectionKind::OptIn
                })
                .map(|(_, check)| &check.unit)
                .filter(|unit| unit.tool == Tool::Tsc && unit.from_root(path).is_some());
            js::configs::javascript_typecheck(&loaded.root, path, units).map_err(|why| {
                Diagnostic::error(&lint::UNCOVERED_SOURCE, format!("{path}: {why}")).into()
            })
        }
        Some("js" | "jsx" | "mjs" | "cjs") => Ok(true),
        _ => Ok(false),
    }
}

/// One unit's standing under the gate's coverage rule: the rung it ran on, its verdict, and the
/// source paths its checker positively reported checking.
#[derive(Clone, Copy)]
pub(in crate::commands) struct Claim<'a> {
    pub(in crate::commands) rung: Rung,
    pub(in crate::commands) status: Status,
    pub(in crate::commands) covered: &'a BTreeSet<String>,
}

impl<'a> Claim<'a> {
    pub(in crate::commands) fn of(rung: Rung, unit: &'a UnitResult) -> Self {
        Self {
            rung,
            status: unit.status(),
            covered: unit.covered_paths(),
        }
    }
}

/// The gate's coverage rule, the one copy every caller applies. Each changed gate source must be
/// covered by a passing unit on the rung that `kind` checks, so a formatter never supplies lint
/// coverage. A failed unit already fails the rung, so no coverage diagnostic is added then.
fn rule(kind: Kind, sources: &[String], claims: &[Claim<'_>]) -> Option<Diagnostic> {
    if claims.iter().any(|claim| claim.status == Status::Failed) {
        return None;
    }
    let rung = match kind {
        Kind::Lint => Rung::Lint,
        Kind::Typecheck => Rung::Typecheck,
    };
    let missing: Vec<_> = sources
        .iter()
        .filter(|path| {
            !claims.iter().any(|claim| {
                claim.status == Status::Passed
                    && claim.rung == rung
                    && claim.covered.contains(*path)
            })
        })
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

/// The rule over a worker's fresh and credited results, each on its configured rung.
pub(super) fn uncovered(
    loaded: &Loaded,
    pick: &Pick,
    results: &[UnitResult],
) -> Option<Diagnostic> {
    let claims: Vec<_> = results
        .iter()
        .map(|unit| Claim::of(loaded.config.model.targets[unit.name()].rung, unit))
        .collect();
    rule(pick.kind, &pick.gate_sources, &claims)
}
