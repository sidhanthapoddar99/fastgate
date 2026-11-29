//! Run the formatter in chunks small enough for one command line.

use super::{Ctx, invoke};
use crate::inputs::{Paths, configs};
use crate::result::{Evidence, Requirement, UnitResult, findings_fit};
use crate::tool::{Argv, Mode};
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

const ARGV_BYTES: usize = 96 * 1024;

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, argv, paths) {
        Ok(evidence) => evidence.finish(result),
        Err(d) => result.not_run(*d),
    }
}

fn checked(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &Paths) -> invoke::Result<Evidence> {
    let configs = configs::resolve(unit, ctx.root, &paths.tree);
    let watched: Vec<String> = paths.tree.iter().chain(&configs).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let mut evidence = Evidence::new(&paths.tree, Requirement::Files);
    let mut selected = Vec::new();
    for chunk in chunks(&paths.tree) {
        check_chunk(unit, ctx, argv, chunk, &mut (&mut evidence, &mut selected))?;
    }
    super::unchanged(unit, ctx, &before, &watched)?;
    if ctx.mode == Mode::Check {
        paths
            .ensure_covered(unit, &selected)
            .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    }
    Ok(evidence)
}

/// Use the formatter's own counts to separate checked files from unsupported and ignored inputs.
fn check_chunk(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    chunk: &[String],
    (evidence, selected): &mut (&mut Evidence, &mut Vec<String>),
) -> invoke::Result<()> {
    let given: Vec<String> = chunk
        .iter()
        .filter_map(|f| unit.from_root(f))
        .map(crate::inputs::word)
        .collect();
    let report = invoke::check(unit, ctx, argv, &given)?;
    let distinct = report
        .findings
        .iter()
        .filter_map(|f| f.file.as_deref())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let count = report.checked.unwrap_or(distinct);
    findings_fit(chunk, count, &report.findings).map_err(|why| invoke::unreadable(unit, why))?;
    if ctx.mode == Mode::Check && count > 0 && count < chunk.len() {
        let before = selected.len();
        let (left, right) = chunk.split_at(chunk.len() / 2);
        check_chunk(unit, ctx, argv, left, &mut (evidence, selected))?;
        check_chunk(unit, ctx, argv, right, &mut (evidence, selected))?;
        if report.checked.is_some() && selected.len() - before != count {
            return Err(invoke::unreadable(
                unit,
                "formatter counts disagree when checking the same files",
            ));
        }
        return Ok(());
    }
    if count == chunk.len() {
        selected.extend_from_slice(chunk);
    }
    evidence
        .record(chunk, count, report.findings)
        .map_err(|why| invoke::unreadable(unit, why))
}

/// The files in runs short enough for one command line.
fn chunks(files: &[String]) -> Vec<&[String]> {
    let mut out = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, f) in files.iter().enumerate() {
        if bytes + f.len() + 1 > ARGV_BYTES && i > start {
            out.push(&files[start..i]);
            (start, bytes) = (i, 0);
        }
        bytes += f.len() + 1;
    }
    if start < files.len() {
        out.push(&files[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_are_split_and_short_ones_kept_whole() {
        let short: Vec<String> = (0..10).map(|i| format!("f{i}.ts")).collect();
        assert_eq!(chunks(&short).len(), 1);
        let long: Vec<String> = (0..20_000)
            .map(|i| format!("apps/x/file{i:05}.ts"))
            .collect();
        let parts = chunks(&long);
        assert!(parts.len() > 1);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), long.len());
        assert!(chunks(&[]).is_empty());
    }
}
