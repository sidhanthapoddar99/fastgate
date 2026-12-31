//! Bind mypy's reported source roots to the operands received by the checker.

use crate::inputs::{self, Paths};
use crate::run::{
    Ctx, Scope, Watch, invoke,
    whole::{Inventory, operands, verified},
};
use crate::tool::Argv;
use fastgate_base::fs::inspect::{self, Identity};
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::{Evidence, UnitResult};
use fastgate_workspace::check::Unit;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::io;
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
    let mut result = result.clone();
    result.cached = report.report.cached;
    if result.cached > 0 && !unit.incremental {
        return Err(invoke::unreadable(
            unit,
            "answered from a cache the config keeps off",
        ));
    }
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
    if files.iter().any(|file| !watch.native_source(paths, file)) {
        return Err(invoke::unreadable(
            unit,
            "reported a source outside the observed inputs",
        ));
    }
    operands::require_covered(unit, &supplied, &files)?;
    watch.require_sources(unit, ctx, paths, &files)?;
    let observed = outside_environments(&report.report.dependencies, place);
    let imports = watch.native.namespaces.imports(unit, &observed, place)?;
    watch.require(unit, ctx, &imports)?;
    let deps =
        inputs::diagnostic_paths(&report.report.dependencies, &report.report.findings, place)
            .map_err(|why| invoke::unreadable(unit, why))?;
    let witness: Vec<_> = report
        .report
        .dependencies
        .iter()
        .chain(&report.report.programs)
        .map(|path| cwd.join(path))
        .chain(watch.native.import_paths.iter().cloned())
        .chain(super::configs::search_variables(&cwd))
        .map(|path| {
            fastgate_diag::findings::finding::slashed(&fastgate_diag::findings::finding::lexical(
                &path,
            ))
        })
        .collect();
    let inventory = Inventory::discovered(unit, paths, Scope::Full, &files);
    let mut evidence = verified(unit, ctx, &result, inventory, report, &deps)?;
    evidence.witness(witness);
    Ok(evidence)
}

/// The `paths` that lie in no virtual environment of the checkout. The walk before the launch leaves
/// an environment out, as mypy does when it looks for sources. What mypy read there is bound like a
/// file outside the checkout: the launch binds the environment, and the evidence binds each file.
fn outside_environments(paths: &[String], place: Place<'_>) -> Vec<String> {
    let mut homes = BTreeSet::new();
    let mut in_one = |path: &String| {
        let absolute = fastgate_diag::findings::finding::lexical(&place.cwd.join(path));
        let dirs = absolute.ancestors().skip(1);
        let mut dirs = dirs.take_while(|dir| *dir != place.root && dir.starts_with(place.root));
        let home = dirs.find(|dir| homes.contains(*dir) || dir.join("pyvenv.cfg").is_file());
        home.map(|home| homes.insert(home.to_owned())).is_some()
    };
    let others = paths.iter().filter(|path| !in_one(path));
    others.cloned().collect()
}

/// The directories mypy may report as source-less namespace packages.
#[derive(Default)]
pub(crate) struct Namespaces(BTreeMap<PathBuf, Identity>);

impl Namespaces {
    pub(crate) fn take<'a>(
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
                recorded.insert(
                    dir.to_path_buf(),
                    Identity::from_path(&root.join(dir), &meta)?,
                );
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
            .map(|path| fastgate_diag::findings::finding::lexical(&place.cwd.join(path)))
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
            } else if !meta.is_dir()
                || self.0.get(&path)
                    != Some(
                        &Identity::from_path(&place.root.join(&path), &meta)
                            .map_err(|_| missing())?,
                    )
            {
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
    inspect::metadata(root, path)
}
