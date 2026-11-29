//! Bind mypy's reported source roots to the operands received by the checker.

use super::{Ctx, invoke, whole::verified};
use crate::finding::Place;
use crate::inputs::{self, Paths};
use crate::result::{Evidence, UnitResult};
use crate::tool::Argv;
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;

pub(super) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let supplied = mypy_operands(unit, ctx, &paths.given)?;
    let report = invoke::check(unit, ctx, argv, &paths.given)?;
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let files = inputs::listed_records(
        unit.tool,
        report.report.sources.iter().map(String::as_str),
        place,
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    paths
        .ensure_covered(unit, &files)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    if files
        .iter()
        .any(|file| paths.tree.binary_search(file).is_err())
    {
        return Err(invoke::unreadable(
            unit,
            "reported a source outside the observed inputs",
        ));
    }
    if supplied.iter().any(|operand| !operand.covered(&files)) {
        return Err(invoke::unreadable(
            unit,
            "the report omitted a supplied operand",
        ));
    }
    let deps =
        inputs::diagnostic_paths(&report.report.dependencies, &report.report.findings, place)
            .map_err(|why| invoke::unreadable(unit, why))?;
    verified(unit, result, files, report, &deps)
}

enum Operand {
    File(String),
    Directory(String),
}

impl Operand {
    fn covered(&self, files: &[String]) -> bool {
        match self {
            Self::File(name) => files.binary_search(name).is_ok(),
            Self::Directory(name) => files.iter().any(|file| {
                name.is_empty()
                    || file
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.starts_with('/'))
            }),
        }
    }
}

/// Record the actual argv operands and their file kinds before the checker can change them.
fn mypy_operands(unit: &Unit, ctx: &Ctx<'_>, given: &[String]) -> invoke::Result<Vec<Operand>> {
    given
        .iter()
        .map(|word| {
            let operand = crate::finding::lexical(&unit.cwd(ctx.root).join(word));
            let relative = operand
                .strip_prefix(ctx.root)
                .map_err(|_| invoke::unreadable(unit, "an operand is outside the project"))?;
            let name = crate::finding::slashed(relative);
            if name.is_empty() {
                return Ok(Operand::Directory(name));
            }
            let metadata = fast_gate_findings::input::metadata(ctx.root, relative)
                .map_err(|_| invoke::unreadable(unit, "an operand could not be inspected"))?;
            match metadata {
                Some(entry) if entry.is_file() => Ok(Operand::File(name)),
                Some(entry) if entry.is_dir() => Ok(Operand::Directory(name)),
                _ => Err(invoke::unreadable(
                    unit,
                    "an operand does not name a regular file or directory",
                )),
            }
        })
        .collect()
}
