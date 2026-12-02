//! Use rustfmt's file operands with the same language edition Cargo would select.

use super::super::{Ctx, Scope, Watch, by_file, invoke};
use crate::inputs::{self, Paths};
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
    let files: Vec<_> = all.into_iter().filter(|file| scope.allows(file)).collect();
    if files.is_empty() {
        return Ok(None);
    }
    watch.require(unit, ctx, &files)?;
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    let mut editions = BTreeMap::new();
    for file in &files {
        let edition = edition(unit, ctx.root, file, &mut editions)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        groups.entry(edition).or_default().push(file.clone());
    }
    let mut evidence = Evidence::files(result.clone(), &files);
    for (edition, group) in groups {
        for batch in by_file::chunks(&group) {
            observe(unit, ctx, &edition, batch, &mut evidence)?;
        }
    }
    Ok(Some(evidence))
}

fn observe(
    unit: &Unit,
    ctx: &Ctx<'_>,
    edition: &str,
    batch: &[String],
    evidence: &mut Evidence,
) -> invoke::Result<()> {
    let argv = crate::tool::Argv::new(crate::Tool::Rustfmt, Mode::Check, ctx.threads)
        .expect("rustfmt checks files");
    let option = format!("--edition={edition}");
    let operands: Vec<_> = batch
        .iter()
        .filter_map(|file| unit.from_root(file))
        .map(inputs::word)
        .collect();
    let checked = invoke::check_words(unit, ctx, &argv.words(&[option], &operands))?;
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

fn edition(
    unit: &Unit,
    root: &Path,
    file: &str,
    editions: &mut BTreeMap<std::path::PathBuf, String>,
) -> Result<String, String> {
    if let Some(edition) = unit
        .args
        .iter()
        .find_map(|arg| arg.strip_prefix("--edition="))
    {
        return Ok(edition.to_owned());
    }
    let path = root.join(file);
    let manifest = path
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("Cargo.toml"))
        .take_while(|path| path.starts_with(root))
        .find(|path| path.is_file())
        .ok_or_else(|| format!("has no Cargo manifest for {file}; configure its edition"))?;
    if let Some(edition) = editions.get(&manifest) {
        return Ok(edition.clone());
    }
    let edition = manifest_edition(root, &manifest)?;
    editions.insert(manifest, edition.clone());
    Ok(edition)
}

fn manifest_edition(root: &Path, manifest: &Path) -> Result<String, String> {
    let doc = super::toml_file(manifest)?;
    let package = doc
        .get("package")
        .ok_or("Rust source has no package edition")?;
    match package.get("edition") {
        None => Ok("2015".into()),
        Some(toml::Value::String(edition)) => Ok(edition.clone()),
        Some(value) if value.get("workspace").and_then(toml::Value::as_bool) == Some(true) => {
            // An explicit workspace path overrides the usual ancestor search.
            let directory = manifest.parent().ok_or("manifest has no parent")?;
            if let Some(workspace) = package.get("workspace").and_then(toml::Value::as_str) {
                let path = directory
                    .join(workspace)
                    .join("Cargo.toml")
                    .canonicalize()
                    .map_err(|_| "the package workspace could not be resolved")?;
                if !path.starts_with(root) {
                    return Err("the package workspace is outside the project".into());
                }
                return workspace_edition(&super::toml_file(&path)?)
                    .ok_or_else(|| "the workspace declares no edition".into());
            }
            for directory in directory
                .ancestors()
                .take_while(|dir| dir.starts_with(root))
            {
                let manifest = directory.join("Cargo.toml");
                if manifest.is_file()
                    && let Some(edition) = workspace_edition(&super::toml_file(&manifest)?)
                {
                    return Ok(edition);
                }
            }
            Err("the workspace declares no edition".into())
        }
        _ => Err("Cargo's package edition could not be determined".into()),
    }
}

fn workspace_edition(doc: &toml::Value) -> Option<String> {
    doc.get("workspace")?
        .get("package")?
        .get("edition")?
        .as_str()
        .map(str::to_owned)
}
