//! Use rustfmt's file operands with the same language edition Cargo would select.

pub mod report;

use crate::inputs::{self as configs, FormatFolder as Folder, FormatWalk};
use crate::metadata::lint::{Metadata as Workspace, Package};
use fastgate_diag::findings::result::{Evidence, Invocation, UnitResult};
use fastgate_exec::process::capture::Session;
use fastgate_lint::inputs::{self, Paths};
use fastgate_lint::pool;
use fastgate_lint::run::{Ctx, Scope, Watch, by_file, invoke};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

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
    for path in paths.iter().filter(|path| path.ends_with(".rs")) {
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
mod tests {
    use super::*;
    use crate::inputs::parsed_below;

    /// Reading the manifests again for each file took longer than rustfmt itself.
    #[test]
    fn the_files_of_a_folder_share_one_look_at_its_configs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("a/src/deep")).unwrap();
        for (name, text) in [
            ("Cargo.toml", "[workspace]\nmembers = ['a']\n"),
            ("a/Cargo.toml", "[package]\nname = 'a'\n"),
            ("a/src/deep/rustfmt.toml", "edition = '2024'\n"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let unit = Unit {
            name: "format".into(),
            tool: Tool::Rustfmt,
            root: String::new(),
            paths: Vec::new(),
            args: Vec::new(),
            version: String::new(),
            launcher: Vec::new(),
            executable: None,
            project_file: None,
            clippy: Default::default(),
            incremental: false,
        };
        let looks = |files: &[String], scope: Scope<'_>| {
            let before = parsed_below(&root);
            let sources = sources(&unit, &root, files, scope).unwrap();
            (sources, parsed_below(&root) - before)
        };
        let two = ["a/src/f0.rs", "a/src/deep/f0.rs"].map(str::to_owned);
        let many = |folder: &'static str| (0..50).map(move |at| format!("{folder}/f{at}.rs"));
        let many: Vec<_> = many("a/src").chain(many("a/src/deep")).collect();
        let (few, once) = looks(&two, Scope::Full);
        let (all, again) = looks(&many, Scope::Full);
        assert_eq!((few.len(), all.len()), (2, 100));
        assert_eq!(again, once, "configs parsed for 100 files as for two");
        let manifest = RustfmtEdition::Manifest(root.join("a/Cargo.toml"));
        assert!(all[..50].iter().all(|source| source.edition == manifest));
        assert!(
            all[50..]
                .iter()
                .all(|source| source.edition == RustfmtEdition::Config)
        );

        let changes = |name: &str| BTreeSet::from([name.to_owned()]);
        let edited = changes("a/src/f7.rs");
        assert_eq!(looks(&many, Scope::Changed(&edited)).0.len(), 1);
        let config = changes("a/src/deep/rustfmt.toml");
        let (reached, _) = looks(&many, Scope::Changed(&config));
        assert_eq!(
            reached,
            all[50..],
            "a changed config reaches its folder's files"
        );
    }
}
