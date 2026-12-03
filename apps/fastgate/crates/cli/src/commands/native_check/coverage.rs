use super::{Kind, pick::Pick};
use crate::frame::spec::Failure;
use fastgate_config::{Loaded, keys::project::GateCoverageRung};
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::{Status, Tool, UnitResult, inputs};
use std::collections::BTreeSet;
use std::path::Path;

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

pub(super) fn uncovered(
    loaded: &Loaded,
    pick: &Pick,
    results: &[UnitResult],
) -> Option<Diagnostic> {
    use fastgate_select::Rung;

    if results.iter().any(|unit| unit.status() == Status::Failed) {
        return None;
    }
    let rung = match pick.kind {
        Kind::Lint => Rung::Lint,
        Kind::Typecheck => Rung::Typecheck,
    };
    let missing: Vec<_> = pick
        .gate_sources
        .iter()
        .filter(|path| {
            !results.iter().any(|unit| {
                unit.status() == Status::Passed
                    && loaded.config.model.targets[unit.name()].rung == rung
                    && unit.covered_paths().contains(*path)
            })
        })
        .collect();
    (!missing.is_empty()).then(|| {
        let mut diagnostic = Diagnostic::error(
            &lint::UNCOVERED_SOURCE,
            format!(
                "{} did not cover {} changed source path(s)",
                pick.kind.name(),
                missing.len()
            ),
        );
        diagnostic.notes.extend(missing.into_iter().cloned());
        diagnostic
    })
}
