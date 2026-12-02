//! Use rustfmt's file operands with the same language edition Cargo would select.

use super::super::{Ctx, Scope, Watch, by_file, invoke};
use super::metadata::{self, Workspace};
use crate::inputs::{self, Paths, rust as configs};
use crate::result::{Evidence, Invocation, UnitResult};
use crate::{Mode, Unit};
use std::collections::BTreeMap;
use std::path::Path;

pub(in super::super) fn run(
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
    let scope = config_scope(unit, ctx.root, scope)?;
    for file in all {
        let source = ctx.root.join(&file);
        let (paths, effective) = configs::format_configs(ctx.root, &source)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        let config_changed = matches!(scope, Scope::Changed(changed) if
            paths.iter().any(|path| changed.contains(&inputs::configs::shown(ctx.root, path))));
        if scope.allows(&file) || config_changed {
            let edition = edition(unit, ctx, &source, effective.as_deref(), &mut workspaces)?;
            groups.entry(edition).or_default().push(file);
        }
    }
    let files: Vec<_> = groups.values().flatten().cloned().collect();
    if files.is_empty() {
        return Ok(None);
    }
    watch.require(unit, ctx, &files)?;
    let mut evidence = Evidence::files(result.clone(), &files);
    for (edition, group) in groups {
        for batch in by_file::chunks(&group) {
            observe(unit, ctx, edition.as_deref(), batch, &mut evidence)?;
        }
    }
    Ok(Some(evidence))
}

fn observe(
    unit: &Unit,
    ctx: &Ctx<'_>,
    edition: Option<&str>,
    batch: &[String],
    evidence: &mut Evidence,
) -> invoke::Result<()> {
    let argv = crate::tool::Argv::new(crate::Tool::Rustfmt, Mode::Check, ctx.threads)
        .expect("rustfmt checks files");
    let options: Vec<_> = edition
        .map(|value| format!("--edition={value}"))
        .into_iter()
        .collect();
    let operands: Vec<_> = batch
        .iter()
        .filter_map(|file| unit.from_root(file))
        .map(inputs::word)
        .collect();
    let checked = invoke::check_words(unit, ctx, &argv.words(&options, &operands))?;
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

fn config_scope<'a>(unit: &Unit, root: &Path, scope: Scope<'a>) -> invoke::Result<Scope<'a>> {
    let Scope::Changed(changes) = scope else {
        return Ok(scope);
    };
    let configs =
        configs::shared_configs(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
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

fn edition(
    unit: &Unit,
    ctx: &Ctx<'_>,
    source: &Path,
    effective: Option<&Path>,
    workspaces: &mut Vec<Workspace>,
) -> invoke::Result<Option<String>> {
    if let Some(config) = effective
        && configs::has_edition(config).map_err(|why| invoke::unreadable(unit, &why))?
    {
        return Ok(None);
    }
    if let Some(edition) = unit
        .args
        .iter()
        .find_map(|arg| arg.strip_prefix("--edition="))
    {
        return Ok(Some(edition.to_owned()));
    }
    let manifest = configs::manifest(ctx.root, source)
        .map_err(|why| invoke::unreadable(unit, &why))?
        .ok_or_else(|| {
            invoke::unreadable(
                unit,
                "a Rust source has no Cargo manifest; configure its edition",
            )
        })?;
    let package = package(unit, ctx, &manifest, workspaces)?;
    Ok(Some(
        package
            .targets
            .iter()
            .find(|target| target.src_path == source)
            .map_or_else(|| package.edition.clone(), |target| target.edition.clone()),
    ))
}

fn package<'a>(
    unit: &Unit,
    ctx: &Ctx<'_>,
    manifest: &Path,
    workspaces: &'a mut Vec<Workspace>,
) -> invoke::Result<&'a metadata::Package> {
    let workspace = workspaces.iter().position(|workspace| {
        workspace
            .packages
            .iter()
            .any(|package| package.manifest_path == manifest)
    });
    let workspace = match workspace {
        Some(index) => &workspaces[index],
        None => {
            workspaces.push(metadata::read(unit, ctx, manifest)?);
            workspaces.last().expect("workspace was loaded")
        }
    };
    workspace
        .packages
        .iter()
        .find(|package| package.manifest_path == manifest)
        .ok_or_else(|| invoke::unreadable(unit, "Cargo did not report the source's package"))
}
