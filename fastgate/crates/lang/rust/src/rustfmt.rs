//! Use rustfmt's file operands with the same language edition Cargo would select.

pub mod report;

use crate::inputs as configs;
use crate::metadata::lint::{Metadata as Workspace, Package};
use fastgate_diag::findings::result::{Evidence, Invocation, UnitResult};
use fastgate_exec::process::capture::Session;
use fastgate_lint::inputs::{self, Paths};
use fastgate_lint::pool;
use fastgate_lint::run::{Ctx, Scope, Watch, by_file, invoke};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// One Rust source in scope and where its edition comes from.
#[derive(Debug, PartialEq, Eq)]
struct RustfmtSource {
    path: String,
    edition: RustfmtEdition,
}

/// Where a source's rustfmt edition comes from.
#[derive(Debug, PartialEq, Eq)]
enum RustfmtEdition {
    /// Its rustfmt config sets one.
    Config,
    /// The unit's `--edition=` argument.
    Explicit(String),
    /// The edition Cargo gives its target in this manifest.
    Manifest(PathBuf),
}

/// Checks the unit's Rust sources with rustfmt. The files of one edition go to as many calls as the
/// unit has threads, because rustfmt uses one thread for all its files.
pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    paths: &Paths,
    watch: &Watch,
    scope: Scope<'_>,
    result: &UnitResult,
) -> invoke::Result<Option<Evidence>> {
    let all: Vec<_> = paths
        .tree
        .iter()
        .filter(|name| name.ends_with(".rs"))
        .cloned()
        .collect();
    if !scope.partial() {
        paths
            .ensure_covered(unit, &all)
            .map_err(|why| invoke::unreadable(unit, &why))?;
    }
    let mut groups = BTreeMap::<Option<String>, Vec<String>>::new();
    let mut workspaces = Vec::new();
    let sources =
        sources(unit, ctx.root, &all, scope).map_err(|why| invoke::unreadable(unit, &why))?;
    for input in sources {
        let input = input.map_err(|why| invoke::unreadable(unit, &why))?;
        let source = ctx.root.join(&input.path);
        let edition = input.edition.resolve(unit, ctx, &source, &mut workspaces)?;
        groups.entry(edition).or_default().push(input.path);
    }
    let files: Vec<_> = groups.values().flatten().cloned().collect();
    if files.is_empty() {
        return Ok(None);
    }
    watch.require(unit, ctx, &files)?;
    let mut evidence = Evidence::files(result.clone(), &files);
    // Calls can only run side by side in a session that tells their processes apart.
    let overlap = ctx.control.session.is_some_and(Session::can_overlap);
    let lanes = if overlap { ctx.threads } else { 1 };
    let batches: Vec<_> = groups
        .iter()
        .flat_map(|(edition, group)| {
            let batches = by_file::batches(group, lanes).into_iter();
            batches.map(|batch| (edition.as_deref(), batch))
        })
        .collect();
    let failed = AtomicBool::new(false);
    let checked = pool::each(&batches, lanes, |(edition, batch)| {
        // Nothing starts after a fault.
        (!failed.load(Ordering::Relaxed)).then(|| {
            let checked = call(unit, ctx, *edition, batch);
            failed.fetch_or(checked.is_err(), Ordering::Relaxed);
            checked
        })
    });
    // A batch without an answer only stands beside a fault, which ends the unit here.
    let checked = checked.into_iter().map(Option::transpose);
    let checked: Vec<_> = checked.collect::<invoke::Result<_>>()?;
    for ((_, batch), checked) in batches.iter().zip(checked) {
        if let Some(checked) = checked {
            record(unit, batch, checked, &mut evidence)?;
        }
    }
    Ok(Some(evidence))
}

/// Resolve the parent-side inputs that choose rustfmt's edition argument before launching it.
fn sources<'a>(
    unit: &'a Unit,
    root: &'a Path,
    paths: &'a [String],
    scope: Scope<'a>,
) -> Result<impl Iterator<Item = Result<RustfmtSource, String>> + 'a, String> {
    let scope = config_scope(unit, root, scope)?;
    Ok(paths
        .iter()
        .filter(|path| path.ends_with(".rs"))
        .filter_map(move |path| selected(unit, root, path, scope).transpose()))
}

fn selected(
    unit: &Unit,
    root: &Path,
    path: &str,
    scope: Scope<'_>,
) -> Result<Option<RustfmtSource>, String> {
    let source = root.join(path);
    let (watched, config) = configs::format_configs(root, &source)?;
    let config_changed = matches!(scope, Scope::Changed(changed) if
        watched.iter().any(|path| changed.contains(&inputs::configs::shown(root, path))));
    if !scope.allows(path) && !config_changed {
        return Ok(None);
    }
    let edition = edition_source(unit, root, &source, config.as_deref())?;
    Ok(Some(RustfmtSource {
        path: path.to_owned(),
        edition,
    }))
}

/// One rustfmt over the files of `batch`.
fn call(
    unit: &Unit,
    ctx: &Ctx<'_>,
    edition: Option<&str>,
    batch: &[String],
) -> invoke::Result<invoke::Checked> {
    let argv = crate::lint::argv(Tool::Rustfmt, ctx.threads);
    let options: Vec<_> = edition
        .map(|value| format!("--edition={value}"))
        .into_iter()
        .collect();
    let operands: Vec<_> = batch
        .iter()
        .filter_map(|file| unit.from_root(file))
        .map(fastgate_workspace::check::paths::word)
        .collect();
    invoke::check_words(unit, ctx, &argv.words(&options, &operands))
}

fn record(
    unit: &Unit,
    batch: &[String],
    checked: invoke::Checked,
    evidence: &mut Evidence,
) -> invoke::Result<()> {
    evidence
        .record_invocation(Invocation {
            unit: (&unit.name, unit.tool.name()),
            exit: checked.exit,
            supplied: batch,
            checked: batch,
            excluded: &[],
            dependencies: &[],
            findings: checked.report.findings,
        })
        .map_err(|why| invoke::unreadable(unit, why))
}

fn config_scope<'a>(unit: &Unit, root: &Path, scope: Scope<'a>) -> Result<Scope<'a>, String> {
    let Scope::Changed(changes) = scope else {
        return Ok(scope);
    };
    let configs = configs::shared_configs(unit, root)?;
    Ok(
        if configs
            .iter()
            .any(|path| changes.contains(&inputs::configs::shown(root, path)))
        {
            Scope::Full
        } else {
            scope
        },
    )
}

fn edition_source(
    unit: &Unit,
    root: &Path,
    source: &Path,
    effective: Option<&Path>,
) -> Result<RustfmtEdition, String> {
    if let Some(config) = effective
        && configs::has_edition(config)?
    {
        return Ok(RustfmtEdition::Config);
    }
    if let Some(edition) = unit
        .args
        .iter()
        .find_map(|arg| arg.strip_prefix("--edition="))
    {
        return Ok(RustfmtEdition::Explicit(edition.to_owned()));
    }
    configs::manifest(root, source)?
        .map(RustfmtEdition::Manifest)
        .ok_or_else(|| {
            format!(
                "{} has no Cargo manifest; configure its edition",
                inputs::configs::shown(root, source)
            )
        })
}

impl RustfmtEdition {
    fn resolve(
        self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        source: &Path,
        workspaces: &mut Vec<Workspace>,
    ) -> invoke::Result<Option<String>> {
        match self {
            Self::Config => Ok(None),
            Self::Explicit(edition) => Ok(Some(edition)),
            Self::Manifest(manifest) => {
                let package = package(unit, ctx, source, &manifest, workspaces)?;
                Ok(Some(
                    package
                        .targets
                        .iter()
                        .find(|target| target.src_path == source)
                        .map_or_else(|| package.edition.clone(), |target| target.edition.clone()),
                ))
            }
        }
    }
}

fn package<'a>(
    unit: &Unit,
    ctx: &Ctx<'_>,
    source: &Path,
    manifest: &Path,
    workspaces: &'a mut Vec<Workspace>,
) -> invoke::Result<&'a Package> {
    let workspace = workspaces.iter().position(|workspace| {
        workspace
            .packages
            .iter()
            .any(|package| package.manifest_path == manifest)
    });
    let workspace = match workspace {
        Some(index) => &workspaces[index],
        None => {
            let launch = crate::toolchain::launch(unit, ctx.root)?;
            workspaces.push(crate::lint::metadata(unit, ctx, &launch, manifest)?);
            workspaces.last().expect("workspace was loaded")
        }
    };
    workspace
        .packages
        .iter()
        .find(|package| package.manifest_path == manifest)
        .ok_or_else(|| {
            invoke::unreadable(
                unit,
                &format!(
                    "Cargo reported no package at {} for {}; set the file's edition in a \
                     rustfmt config or with `--edition=`",
                    inputs::configs::shown(ctx.root, manifest),
                    inputs::configs::shown(ctx.root, source),
                ),
            )
        })
}
