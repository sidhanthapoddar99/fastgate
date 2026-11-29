//! Run the formatter in chunks small enough for one command line.

use super::{Ctx, invoke};
use crate::finding::Finding;
use crate::inputs::{Paths, configs};
use crate::result::UnitResult;
use crate::tool::{Argv, Mode};
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

const ARGV_BYTES: usize = 96 * 1024;

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    mut result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, argv, paths, &mut result) {
        Ok(()) => result.complete(),
        Err(d) => result.not_run(*d),
    }
}

fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: &mut UnitResult,
) -> invoke::Result<()> {
    result.files = paths.tree.len();
    let configs = configs::resolve(unit, ctx.root, &paths.tree);
    let watched: Vec<String> = paths.tree.iter().chain(&configs).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let files: Vec<_> = paths.tree.iter().collect();
    if !checks(unit, ctx, argv, &files, &mut result.findings)? {
        return Err(invoke::error(
            &code::NO_FILES,
            format!(
                "{}: {} checked none of its listed files",
                unit.name,
                unit.tool.name()
            ),
        ));
    }
    super::unchanged(unit, ctx, &before, &watched)?;
    result.checked = files.len();
    Ok(())
}

fn checks(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    files: &[&String],
    found: &mut Vec<Finding>,
) -> invoke::Result<bool> {
    let mut answered = false;
    for chunk in chunks(files) {
        let given: Vec<String> = chunk
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(crate::inputs::word)
            .collect();
        let report = invoke::check(unit, ctx, argv, &given)?;
        answered |= report.checked.unwrap_or(0) > 0
            || !report.findings.is_empty()
            || ctx.mode != Mode::Check;
        found.extend(report.findings);
    }
    Ok(answered)
}

/// The files in runs short enough for one command line.
fn chunks<'a>(files: &'a [&'a String]) -> Vec<&'a [&'a String]> {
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
        let short: Vec<&String> = short.iter().collect();
        assert_eq!(chunks(&short).len(), 1);
        let long: Vec<String> = (0..20_000)
            .map(|i| format!("apps/x/file{i:05}.ts"))
            .collect();
        let long: Vec<&String> = long.iter().collect();
        let parts = chunks(&long);
        assert!(parts.len() > 1);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), long.len());
        assert!(chunks(&[]).is_empty());
    }
}
