//! Use rustfmt's file operands with the same language edition Cargo would select.

pub mod report;

use crate::inputs::{self as configs, FormatFolder as Folder, FormatWalk};
use crate::metadata::lint::{Metadata as Workspace, Package};
use fastgate_base::parallel;
use fastgate_diag::findings::result::{Evidence, Invocation, Reported, UnitResult};
use fastgate_exec::process::capture::Session;
use fastgate_lint::inputs::{self, Paths};
use fastgate_lint::run::{Ctx, Scope, Watch, by_file, invoke};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The files that go into both the invocation and its pass.
pub(crate) fn operand(name: &str) -> bool {
    name.ends_with(".rs")
}

/// One Rust source in scope and where its edition comes from.
#[derive(Debug, PartialEq, Eq)]
struct RustfmtSource {
    path: String,
    edition: RustfmtEdition,
}

/// Where a source's rustfmt edition comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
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
        .filter(|name| operand(name))
        .cloned()
        .collect();
    if !scope.partial() {
        paths
            .ensure_covered(unit, &all)
            .map_err(|why| invoke::unreadable(unit, &why))?;
    }
    let groups = by_edition(unit, ctx, &all, scope)?;
    let files: Vec<_> = groups.values().flatten().cloned().collect();
    if files.is_empty() {
        return Ok(None);
    }
    watch.require(unit, ctx, &files)?;
    if let Some(budget) = ctx.control.report_budget {
        budget.allow_extra(report::allowance(ctx.root, &files));
    }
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
    let checked = side_by_side(unit, &batches, lanes, |(edition, batch)| {
        call(unit, ctx, *edition, batch)
    })?;
    for ((_, batch), checked) in batches.iter().zip(checked) {
        record(unit, batch, checked, &mut evidence)?;
    }
    Ok(Some(evidence))
}

fn by_edition(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
    scope: Scope<'_>,
) -> invoke::Result<BTreeMap<Option<String>, Vec<String>>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut workspaces = Vec::new();
    let sources =
        sources(unit, ctx.root, files, scope).map_err(|why| invoke::unreadable(unit, &why))?;
    for input in sources {
        let source = ctx.root.join(&input.path);
        let edition = input.edition.resolve(unit, ctx, &source, &mut workspaces)?;
        groups.entry(edition).or_default().push(input.path);
    }
    Ok(groups)
}

/// The answer of `check` for each batch, or the fault of one. Nothing starts after a fault. A batch
/// whose check panicked is one too, because nobody looked at its files.
fn side_by_side<B: Sync, R: Send>(
    unit: &Unit,
    batches: &[B],
    lanes: usize,
    check: impl Fn(&B) -> invoke::Result<R> + Sync,
) -> invoke::Result<Vec<R>> {
    let failed = AtomicBool::new(false);
    let answers = parallel::ordered(batches, lanes, |batch| {
        (!failed.load(Ordering::Relaxed)).then(|| {
            let answer = check(batch);
            failed.fetch_or(answer.is_err(), Ordering::Relaxed);
            answer
        })
    });
    let stopped = || Some(Err(invoke::unreadable(unit, "stopped without a result")));
    // A batch that never started stands beside another one's fault, which ends the unit here.
    let answers = answers.into_iter();
    answers
        .filter_map(|answer| answer.unwrap_or_else(stopped))
        .collect()
}

/// The Rust files of `paths` in scope, each with where its edition comes from. One walk answers for
/// all of them, because the files of a folder share their config and their manifest.
fn sources(
    unit: &Unit,
    root: &Path,
    paths: &[String],
    scope: Scope<'_>,
) -> Result<Vec<RustfmtSource>, String> {
    let scope = config_scope(unit, root, scope)?;
    let changes = match scope {
        Scope::Full => None,
        Scope::Changed(changes) => Some(changes),
    };
    let mut walk = FormatWalk::new(root, changes);
    let mut editions = BTreeMap::<PathBuf, RustfmtEdition>::new();
    let mut sources = Vec::new();
    for path in paths.iter().filter(|path| operand(path)) {
        let source = root.join(path);
        let dir = source.parent().unwrap_or(root);
        let folder = walk.folder(dir, &mut BTreeSet::new())?;
        if !scope.allows(path) && !folder.changed {
            continue;
        }
        let edition = match editions.get(dir) {
            Some(known) => known.clone(),
            None => {
                let edition = edition_source(unit, root, &source, folder)?;
                editions.insert(dir.to_owned(), edition.clone());
                edition
            }
        };
        let path = path.clone();
        sources.push(RustfmtSource { path, edition });
    }
    Ok(sources)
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
    invoke::check_words(unit, ctx, &argv.words(&options, &operands), batch)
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
            reported: match checked.report.checked {
                Some(_) => Reported::Files(&checked.report.sources),
                None => Reported::Unknown,
            },
            dependencies: &[],
            findings: checked.report.findings,
        })
        .map_err(|why| invoke::bad_batch(unit, why))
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
    folder: Folder,
) -> Result<RustfmtEdition, String> {
    if let Some(config) = &folder.config
        && configs::has_edition(config)?
    {
        return Ok(RustfmtEdition::Config);
    }
    let mut args = unit.args.iter();
    if let Some(edition) = args.find_map(|arg| arg.strip_prefix("--edition=")) {
        return Ok(RustfmtEdition::Explicit(edition.to_owned()));
    }
    folder
        .manifest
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

#[cfg(test)]
mod tests;
