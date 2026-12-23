//! Reading local directory `replace` manifests from a main module's `go.mod` via Go's own parser.
//!
//! Per Go's module specification, in non-workspace mode only the main module's `go.mod` applies
//! `replace` directives. When `go.mod` contains the `replace` keyword, `go mod edit -json` parses
//! it with Go's `modfile` parser (including `strconv.Unquote` on quoted paths) so fastgate never
//! hand-decodes Go string literals. A workspace's `go.work` names its modules and may replace more,
//! so `go work edit -json` reads it, and every module it names applies its own directives.

use fastgate_run::language::{Ask, ToolQuery};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

const MAX_MOD_BYTES: usize = 4 << 20;

#[derive(Deserialize)]
struct ModEdit {
    #[serde(rename = "Replace", default)]
    replace: Option<Vec<ModReplace>>,
}

#[derive(Deserialize)]
struct WorkEdit {
    #[serde(rename = "Use", default)]
    uses: Option<Vec<WorkUse>>,
}

#[derive(Deserialize)]
struct WorkUse {
    #[serde(rename = "DiskPath")]
    path: String,
}

/// What a `go.work` leads to.
#[derive(Default, PartialEq, Eq, Debug)]
pub(super) struct Workspace {
    /// The folder of each module it names.
    pub(super) folders: Vec<PathBuf>,
    /// The manifests of those modules and of every local folder that it or one of them puts in a
    /// module's place, with the sums beside each.
    pub(super) manifests: BTreeSet<PathBuf>,
}

#[derive(Deserialize)]
struct ModReplace {
    #[serde(rename = "New")]
    new: ModVersion,
}

#[derive(Deserialize)]
struct ModVersion {
    #[serde(rename = "Path", default)]
    path: String,
    #[serde(rename = "Version", default)]
    version: String,
}

/// The `go.sum` beside `go_mod`, when it exists as a regular file.
pub(super) fn sum_beside(go_mod: &Path) -> Option<PathBuf> {
    let sum = go_mod.parent()?.join("go.sum");
    sum.is_file().then_some(sum)
}

/// Resolves `go.sum` beside `go_mod` at most once per unique `go_mod` within an observation.
pub(super) fn sum_beside_cached(
    cache: &mut BTreeMap<PathBuf, Option<PathBuf>>,
    go_mod: &Path,
) -> Option<PathBuf> {
    if let Some(found) = cache.get(go_mod) {
        return found.clone();
    }
    let found = sum_beside(go_mod);
    cache.insert(go_mod.to_owned(), found.clone());
    found
}

/// Every local directory replacement's `go.mod` (and `go.sum`, when present) declared in `gomod`.
/// Skips spawning `go mod edit -json` when `gomod` does not contain the ASCII `replace` keyword;
/// returns `Err` when `gomod` cannot be read or Go cannot parse it.
pub(super) fn local_replace_manifests(
    gomod: &Path,
    cwd: &Path,
    ask: &Ask<'_>,
    sums: &mut BTreeMap<PathBuf, Option<PathBuf>>,
) -> Result<Vec<PathBuf>, String> {
    if fastgate_base::forbidden(gomod) {
        return Err(format!(
            "cannot inspect private module manifest `{}`",
            gomod.display()
        ));
    }
    let gomod_dir = gomod
        .parent()
        .ok_or_else(|| format!("module manifest `{}` has no parent folder", gomod.display()))?;
    let bytes = fastgate_base::fs::regular::read(gomod, MAX_MOD_BYTES)
        .map_err(|why| format!("could not read `{}`: {why:?}", gomod.display()))?
        .ok_or_else(|| {
            format!(
                "module manifest `{}` is absent or too large",
                gomod.display()
            )
        })?;
    // In Go's `go.mod` grammar, `replace` is always a literal ASCII keyword (never quoted/escaped).
    if !bytes.windows(7).any(|window| window == b"replace") {
        return Ok(Vec::new());
    }
    let gomod_str = gomod
        .to_str()
        .ok_or_else(|| format!("module manifest `{}` is not UTF-8", gomod.display()))?;
    let query = ToolQuery::new("go", ["mod", "edit", "-json", gomod_str], cwd);
    let printed = ask(&query)?;
    parse_replace_manifests(gomod_dir, &printed, sums)
}

/// What the workspace file `work` leads to, as Go reads it.
pub(super) fn workspace(
    work: &Path,
    cwd: &Path,
    ask: &Ask<'_>,
    sums: &mut BTreeMap<PathBuf, Option<PathBuf>>,
) -> Result<Workspace, String> {
    let (Some(top), Some(name)) = (work.parent(), work.to_str()) else {
        return Err(format!("cannot name workspace file `{}`", work.display()));
    };
    let query = ToolQuery::new("go", ["work", "edit", "-json", name], cwd);
    let printed = ask(&query)?;
    let parsed: WorkEdit = serde_json::from_str(&printed)
        .map_err(|why| format!("`go work edit -json` printed invalid JSON: {why}"))?;
    let mut found = Workspace::default();
    // Its `replace` lines read as those of a `go.mod` do.
    found
        .manifests
        .extend(parse_replace_manifests(top, &printed, sums)?);
    for module in parsed.uses.unwrap_or_default() {
        let folder = lexical_clean(&top.join(module.path));
        let manifest = folder.join("go.mod");
        let replaced = local_replace_manifests(&manifest, cwd, ask, sums)?;
        found.manifests.extend(replaced);
        found.manifests.extend(sum_beside_cached(sums, &manifest));
        found.manifests.insert(manifest);
        found.folders.push(folder);
    }
    Ok(found)
}

pub(super) fn parse_replace_manifests(
    gomod_dir: &Path,
    printed: &str,
    sums: &mut BTreeMap<PathBuf, Option<PathBuf>>,
) -> Result<Vec<PathBuf>, String> {
    let parsed: ModEdit = serde_json::from_str(printed)
        .map_err(|why| format!("`go mod edit -json` printed invalid JSON: {why}"))?;
    let mut manifests = BTreeSet::new();
    for entry in parsed.replace.unwrap_or_default() {
        if !entry.new.version.is_empty() {
            continue;
        }
        if entry.new.path.is_empty() {
            return Err("`go mod edit -json` reported an empty local replace path".into());
        }
        let target = Path::new(&entry.new.path);
        let dir = if target.is_absolute() {
            lexical_clean(target)
        } else {
            lexical_clean(&gomod_dir.join(target))
        };
        let manifest = dir.join("go.mod");
        if let Some(sum) = sum_beside_cached(sums, &manifest) {
            manifests.insert(sum);
        }
        manifests.insert(manifest);
    }
    Ok(manifests.into_iter().collect())
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(component.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}
