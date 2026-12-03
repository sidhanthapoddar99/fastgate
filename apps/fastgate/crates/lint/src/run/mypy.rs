//! Bind mypy's reported source roots to the operands received by the checker.

use super::{
    Ctx, Watch, invoke,
    whole::{operands, verified},
};
use crate::finding::Place;
use crate::inputs::{self, Paths};
use crate::result::{Evidence, UnitResult};
use crate::tool::Argv;
use crate::unit::Unit;
use fastgate_diag::codes::lint as code;
use fastgate_findings::input::{self, Identity};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn run(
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
        .any(|file| paths.tree.binary_search(file).is_err() && !watch.native_source(file))
    {
        return Err(invoke::unreadable(
            unit,
            "reported a source outside the observed inputs",
        ));
    }
    operands::require_covered(unit, &supplied, &files)?;
    watch.require(unit, ctx, &files)?;
    let imports = watch
        .namespaces
        .imports(unit, &report.report.dependencies, place)?;
    watch.require(unit, ctx, &imports)?;
    bind_cache_imports(ctx, place, &imports, &report.report.dependencies);
    let deps =
        inputs::diagnostic_paths(&report.report.dependencies, &report.report.findings, place)
            .map_err(|why| invoke::unreadable(unit, why))?;
    let witness: Vec<_> = report
        .report
        .dependencies
        .iter()
        .map(|path| crate::finding::slashed(&crate::finding::lexical(&cwd.join(path))))
        .collect();
    let mut evidence = verified(unit, result, files, report, &deps)?;
    evidence.witness(witness);
    Ok(evidence)
}

fn bind_cache_imports(ctx: &Ctx<'_>, place: Place<'_>, files: &[String], reported: &[String]) {
    let Some(runtime) = ctx.control.cache_runtime else {
        return;
    };
    // Namespaces::imports has already verified local source-less namespaces. They
    // are directories, so bind the actual local file imports and all external paths.
    let external = reported
        .iter()
        .map(|path| crate::finding::lexical(&place.cwd.join(path)))
        .filter(|path| !path.starts_with(place.root));
    for path in files
        .iter()
        .map(|path| place.root.join(path))
        .chain(external)
    {
        runtime.bind_mypy(place.root, &path);
    }
}

/// The directories mypy may report as source-less namespace packages.
#[derive(Default)]
pub(super) struct Namespaces(BTreeMap<PathBuf, Identity>);

impl Namespaces {
    pub(super) fn take<'a>(
        root: &Path,
        files: impl IntoIterator<Item = &'a String>,
    ) -> io::Result<Self> {
        let dirs: BTreeSet<_> = files
            .into_iter()
            .flat_map(|file| Path::new(file).ancestors().skip(1))
            .collect();
        let mut recorded = BTreeMap::new();
        for dir in dirs {
            if let Some(meta) = local_metadata(root, dir)?.filter(Metadata::is_dir) {
                recorded.insert(dir.to_path_buf(), Identity::from(&meta));
            }
        }
        Ok(Self(recorded))
    }

    fn imports(
        &self,
        unit: &Unit,
        paths: &[String],
        place: Place<'_>,
    ) -> invoke::Result<Vec<String>> {
        let local: BTreeSet<_> = paths
            .iter()
            .map(|path| crate::finding::lexical(&place.cwd.join(path)))
            .filter_map(|absolute| {
                absolute
                    .strip_prefix(place.root)
                    .ok()
                    .map(Path::to_path_buf)
            })
            .collect();
        let mut files = Vec::new();
        for path in local {
            let missing = || invoke::unreadable(unit, "a local import could not be verified");
            let meta = local_metadata(place.root, &path)
                .ok()
                .flatten()
                .ok_or_else(missing)?;
            if meta.is_file() {
                files.push(path.into_os_string().into_string().map_err(|_| missing())?);
            } else if !meta.is_dir() || self.0.get(&path) != Some(&Identity::from(&meta)) {
                return Err(missing());
            }
        }
        Ok(files)
    }
}

fn local_metadata(root: &Path, path: &Path) -> io::Result<Option<Metadata>> {
    if path.as_os_str().is_empty() {
        return root.symlink_metadata().map(Some);
    }
    input::metadata(root, path)
}
