//! Verify ty's reported inventory before crediting its whole-unit result.

use crate::inputs::{self, Paths};
use crate::run::{
    Ctx, Scope, Watch, invoke,
    whole::{Inventory, operands, verified},
};
use crate::tool::Argv;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::{Evidence, UnitResult};
use fastgate_workspace::check::Unit;
use std::path::{Path, PathBuf};

pub(crate) fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    watch: &Watch,
    result: &UnitResult,
) -> invoke::Result<Evidence> {
    let supplied = operands::supplied_operands(unit, ctx, &paths.given)?;
    let report = invoke::check(unit, ctx, argv, &paths.given)?;
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let sources = inputs::listed_records(
        unit.tool,
        report.report.sources.iter().map(String::as_str),
        place,
    )
    .map_err(|why| invoke::unreadable(unit, &why))?;
    paths
        .ensure_covered(unit, &sources)
        .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
    if sources
        .iter()
        .any(|file| !paths.includes(unit, file) || !watch.native_source(paths, file))
    {
        return Err(invoke::unreadable(
            unit,
            "reported an unobserved or out-of-scope source",
        ));
    }
    operands::require_covered(unit, &supplied, &sources)?;
    watch.require_sources(unit, ctx, paths, &sources)?;
    bind_roots(unit, ctx, &report.report.dependencies)?;
    let searched = super::configs::search_variables(&cwd).map(|path| path.display().to_string());
    let searched: Vec<_> = searched.chain(report.report.dependencies.clone()).collect();
    let configs: Vec<_> = watch
        .configs
        .iter()
        .filter(|name| watch.before.has_file(name))
        .cloned()
        .collect();
    let inventory = Inventory::discovered(unit, paths, Scope::Full, &sources);
    let mut evidence = verified(unit, ctx, result, inventory, report, &configs)?;
    evidence.witness(searched);
    Ok(evidence)
}

fn bind_roots(unit: &Unit, ctx: &Ctx<'_>, paths: &[String]) -> invoke::Result<()> {
    let Some(receipts) = ctx.control.receipts else {
        return Ok(());
    };
    let invalid = |_| invoke::unreadable(unit, "a ty input root could not be verified");
    let mut roots = inputs::Roots::default();
    for path in paths {
        let path = Path::new(path);
        if !path.starts_with(ctx.root) {
            roots.import_path(PathBuf::from(path)).map_err(invalid)?;
        }
    }
    receipts.observe_roots(roots).map_err(invalid)
}
