use super::{Kind, pick::Pick};
use crate::frame::spec::Failure;
use fastgate_config::{Loaded, keys::project::GateCoverageRung};
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::{Status, Tool, UnitResult, inputs};
use fastgate_select::Rung;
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
    let rung = match kind {
        Kind::Lint => GateCoverageRung::Lint,
        Kind::Typecheck => GateCoverageRung::Typecheck,
    };
    let exemptions = loaded
        .project
        .gate_coverage_exempt
        .iter()
        .filter(|entry| entry.value.rungs.contains(&rung))
        .map(|entry| entry.value.matcher())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|why| Diagnostic::error(&lint::BAD_UNIT, why))?;
    let mut required = Vec::new();
    for path in present.iter().filter(|path| changed.contains(*path)) {
        if exemptions.iter().any(|exemption| exemption.is_match(path)) {
            continue;
        }
        if needs_check(kind, loaded, path)? {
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
                        != fastgate_select::SelectionKind::OptIn
                })
                .map(|(_, check)| &check.unit)
                .filter(|unit| unit.tool == Tool::Tsc && unit.from_root(path).is_some());
            inputs::javascript_typecheck(&loaded.root, path, units).map_err(|why| {
                Diagnostic::error(&lint::UNCOVERED_SOURCE, format!("{path}: {why}")).into()
            })
        }
        Some("js" | "jsx" | "mjs" | "cjs") => Ok(true),
        _ => Ok(false),
    }
}

/// One unit's standing under the gate's coverage rule: the rung it ran on, its verdict, and the
/// source paths its checker positively reported checking. A fresh run gives the paths from its
/// evidence; a credited pass gives the covered set stored with it.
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
pub(in crate::commands) fn rule(
    kind: Kind,
    sources: &[String],
    claims: &[Claim<'_>],
) -> Option<Diagnostic> {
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
    rule_for(pick, &claims)
}

/// The rule over a pick's changed gate sources, for any caller that holds the pick: the worker
/// with its results, or a caller that credits stored passes with the covered sets kept with them.
pub(in crate::commands) fn rule_for(pick: &Pick, claims: &[Claim<'_>]) -> Option<Diagnostic> {
    rule(pick.kind, &pick.gate_sources, claims)
}
