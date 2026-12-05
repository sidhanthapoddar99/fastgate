//! A declared inventory comes from the changed-path selector and the tools it is run with.

mod boundary;
mod checks;
mod excludes;
mod explicit;

pub use crate::inventory::SelectionMemo;
pub use checks::{CheckInputs, CheckStamps};
pub use excludes::{default_excludes, ignored_hints};

use crate::input::{InputKind, InputStamp, recheck_input};
use crate::{Unkeyable, inventory};
use fastgate_exec::{forbidden, probe};
use fastgate_workspace::select::Compiled;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

pub struct Request<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    pub protected_dirs: &'a [PathBuf],
    pub compiled: &'a Compiled,
    pub targets: BTreeSet<&'a str>,
    pub tools: &'a [String],
    pub configs: &'a [PathBuf],
    pub search: &'a OsStr,
    pub project: &'a fastgate_workspace::config::project::ProjectFile,
}

pub fn covered_units<'a>(compiled: &'a Compiled, targets: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let mut units = targets.clone();
    loop {
        let covered: Vec<_> = compiled
            .model()
            .targets
            .iter()
            .filter(|(name, target)| {
                !units.contains(name.as_str())
                    && target
                        .covered_by
                        .iter()
                        .any(|by| units.contains(by.name.as_str()))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        if covered.is_empty() {
            return units;
        }
        units.extend(covered);
    }
}

#[derive(Clone)]
pub struct ToolSearch {
    pub cwd: PathBuf,
    pub search: OsString,
    pub programs: Vec<String>,
}

/// The directory revisions are local to this execution. Cache receipts use only the stamps.
pub struct RunInputs {
    stamps: Vec<InputStamp>,
    stores: BTreeMap<PathBuf, excludes::StoreRevision>,
}

impl RunInputs {
    pub fn stamps(&self) -> &[InputStamp] {
        &self.stamps
    }

    pub fn into_stamps(self) -> Vec<InputStamp> {
        self.stamps
    }

    /// Add inputs resolved specifically for this runner.
    pub fn include(&mut self, inputs: impl IntoIterator<Item = InputStamp>) {
        self.stamps.extend(inputs);
        self.stamps.sort_unstable();
        self.stamps.dedup();
    }

    pub fn verify_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        let changed_store = self
            .stores
            .keys()
            .chain(after.stores.keys())
            .find(|path| self.stores.get(*path) != after.stores.get(*path));
        if let Some(path) = changed_store {
            return Err(refusal(&format!(
                "dependency store {path:?} changed during the command"
            )));
        }
        if self.stamps != after.stamps {
            return Err(refusal("the declared inputs changed during the command"));
        }
        Ok(())
    }

    pub fn verify_verdict_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        self.verify_unchanged(after)?;
        if self
            .stamps
            .iter()
            .zip(&after.stamps)
            .any(|(left, right)| !left.same_observation(right))
        {
            return Err(refusal(
                "a declared input was replaced or edited during the command",
            ));
        }
        Ok(())
    }
}

pub fn collect(
    request: &Request<'_>,
    prior: &[InputStamp],
    until: Instant,
) -> Result<Vec<InputStamp>, Unkeyable> {
    collect_inputs(request, prior, until, None, None).map(RunInputs::into_stamps)
}

/// Test declarations can name specific files even when Git ignores them.
pub fn collect_run(
    request: &Request<'_>,
    prior: &[InputStamp],
    until: Instant,
    prepare_tools: &[ToolSearch],
    memo: Option<&SelectionMemo>,
) -> Result<RunInputs, Unkeyable> {
    collect_inputs(request, prior, until, Some(prepare_tools), memo)
}

/// Portable verdicts bind the bytes of their actual command and their consulted configs.
pub fn collect_verdict(
    request: &Request<'_>,
    prior: &[InputStamp],
    until: Instant,
) -> Result<RunInputs, Unkeyable> {
    let mut inputs = collect_run(request, prior, until, &[], None)?;
    let root = request
        .root
        .canonicalize()
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    let mut executable_paths = BTreeSet::new();
    for name in request.tools {
        let path = resolve(request.cwd, request.search, name, &mut BTreeSet::new())
            .ok_or_else(|| refusal("the declared command executable was not found"))?;
        executable_paths.insert((path, InputKind::NativeContent));
    }
    let exact = executable_paths.into_iter().chain(
        request
            .configs
            .iter()
            .cloned()
            .map(|path| (path, InputKind::NativeContent)),
    );
    inputs.include(snapshot(exact, request.root, &root, prior, until)?);
    let version = Path::new("apps/fastgate/VERSION");
    if !version_declared(request) {
        inputs
            .stamps
            .retain(|input| input.key() != (version, InputKind::Content));
    }
    Ok(inputs)
}

fn version_declared(request: &Request<'_>) -> bool {
    const VERSION: &str = "apps/fastgate/VERSION";
    let units = covered_units(request.compiled, &request.targets);
    units.into_iter().any(|unit| {
        request.compiled.model().targets[unit]
            .reads
            .iter()
            .any(|path| path.glob == VERSION)
            || explicit::owner_rules(request.compiled.model(), unit)
                .any(|(_, rule)| rule.paths.iter().any(|path| path.glob == VERSION))
    })
}

fn collect_inputs(
    request: &Request<'_>,
    prior: &[InputStamp],
    until: Instant,
    prepare_tools: Option<&[ToolSearch]>,
    memo: Option<&SelectionMemo>,
) -> Result<RunInputs, Unkeyable> {
    let root = request
        .root
        .canonicalize()
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    let (repo, inventory) = inventory::project_inventory(&root)?;
    let (mut paths, stores) = match prepare_tools {
        Some(_) => explicit::paths(request, &root, until, &repo, &inventory, memo)?,
        None => (
            inventory::map_paths(
                request.compiled,
                &request.targets,
                std::iter::empty(),
                inventory.clone(),
                None,
            )?,
            excludes::PrunedInputs::default(),
        ),
    };
    paths.extend(
        inventory
            .into_iter()
            .filter(|path| settings(Path::new(path)))
            .map(PathBuf::from),
    );
    let mut executables = tools(request)?;
    for tools in prepare_tools.into_iter().flatten() {
        for name in &tools.programs {
            require_executable(&mut executables, &tools.cwd, &tools.search, name)?;
        }
    }
    let inputs = paths
        .into_iter()
        .map(|path| (request.root.join(path), InputKind::Content))
        .chain(
            stores
                .metadata
                .into_iter()
                .map(|path| (request.root.join(path), InputKind::Metadata)),
        )
        .chain(
            stores
                .interpreters
                .into_iter()
                .map(|path| (path, InputKind::NativeContent)),
        )
        .chain(
            request
                .configs
                .iter()
                .cloned()
                .map(|path| (path, InputKind::Content)),
        )
        .chain(executables);
    let mut stamps = snapshot(inputs, request.root, &root, prior, until)?;
    stamps.extend(stores.link_stamps.into_values());
    stamps.sort_unstable();
    Ok(RunInputs {
        stamps,
        stores: stores.revisions,
    })
}

fn snapshot(
    inputs: impl Iterator<Item = (PathBuf, InputKind)>,
    requested_root: &Path,
    root: &Path,
    prior: &[InputStamp],
    until: Instant,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let mut stamps = BTreeSet::new();
    let prior: BTreeMap<_, _> = prior.iter().map(|input| (input.key(), input)).collect();
    for (path, kind) in inputs.collect::<BTreeSet<_>>() {
        probe::remaining(until).map_err(|_| refusal("the declared input check timed out"))?;
        let path = match path.strip_prefix(requested_root) {
            Ok(relative) => root.join(relative),
            Err(_) => path,
        };
        let key = path.strip_prefix(root).unwrap_or(&path);
        let hint = prior.get(&(key, kind)).copied();
        let stamp = recheck_input(root, path, kind, hint)
            .map_err(|_| refusal("a declared input could not be fingerprinted"))?;
        stamps.insert(stamp.relative_to(root));
    }
    Ok(stamps.into_iter().collect())
}

pub(crate) fn settings(path: &Path) -> bool {
    path.ends_with(".cargo/config")
        || path.ends_with(".cargo/config.toml")
        || matches!(
            path.file_name().and_then(OsStr::to_str),
            Some(
                "Cargo.lock"
                    | "bun.lock"
                    | "bun.lockb"
                    | "package-lock.json"
                    | "npm-shrinkwrap.json"
                    | "pnpm-lock.yaml"
                    | "yarn.lock"
                    | "uv.lock"
                    | "poetry.lock"
                    | "Pipfile.lock"
                    | "go.sum"
                    | ".mise.toml"
                    | "mise.toml"
                    | ".tool-versions"
                    | "rust-toolchain.toml"
                    | "rust-toolchain"
            )
        )
}

fn tools(request: &Request<'_>) -> Result<BTreeSet<(PathBuf, InputKind)>, Unkeyable> {
    let mut inputs = BTreeSet::new();
    let mut names: BTreeSet<&str> = [
        "bun", "node", "mise", "cargo", "rustc", "python3", "uv", "go", "sh",
    ]
    .into_iter()
    .collect();
    names.extend(request.tools.iter().map(String::as_str));
    for name in names {
        let Some(path) = resolve(request.cwd, request.search, name, &mut inputs) else {
            if request.tools.iter().any(|required| required == name) {
                return Err(refusal("a declared command executable was not found"));
            }
            continue;
        };
        executable(&mut inputs, path)?;
    }
    Ok(inputs)
}

fn require_executable(
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
    cwd: &Path,
    search: &OsStr,
    name: &str,
) -> Result<(), Unkeyable> {
    let path = resolve(cwd, search, name, inputs)
        .ok_or_else(|| refusal("a needed prepare command executable was not found"))?;
    executable(inputs, path)
}

fn resolve(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
) -> Option<PathBuf> {
    let paths = if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        vec![cwd.join(name)]
    } else {
        std::env::split_paths(search)
            .map(|dir| cwd.join(dir).join(name))
            .collect()
    };
    for path in paths {
        #[cfg(windows)]
        let path = if path.extension().is_none() {
            path.with_extension(std::env::consts::EXE_EXTENSION)
        } else {
            path
        };
        if forbidden(&path) {
            continue;
        }
        inputs.insert((path.clone(), InputKind::Metadata));
        let exists = fs::metadata(&path).is_ok_and(|meta| native_executable(&path, &meta));
        if exists {
            return Some(path);
        }
    }
    None
}

#[cfg(unix)]
fn native_executable(_: &Path, meta: &fs::Metadata) -> bool {
    meta.is_file() && fastgate_store::file::attributes(meta) & 0o111 != 0
}

#[cfg(windows)]
fn native_executable(path: &Path, meta: &fs::Metadata) -> bool {
    meta.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::EXE_EXTENSION))
}

fn executable(inputs: &mut BTreeSet<(PathBuf, InputKind)>, path: PathBuf) -> Result<(), Unkeyable> {
    let canonical = path
        .canonicalize()
        .map_err(|_| refusal("a declared tool could not be resolved"))?;
    if forbidden(&canonical) {
        return Err(refusal("a declared tool resolves through a private path"));
    }
    inputs.insert((path, InputKind::Executable));
    inputs.insert((canonical, InputKind::Executable));
    Ok(())
}

/// A target inherits PATH unless its own command environment sets it.
pub fn search(environment: &[(OsString, OsString)]) -> OsString {
    environment
        .iter()
        .find(|(name, _)| name == "PATH")
        .map_or_else(default_search, |(_, value)| value.clone())
}

#[cfg(unix)]
fn default_search() -> OsString {
    OsString::from("/usr/local/bin:/usr/bin:/bin")
}

#[cfg(windows)]
fn default_search() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

fn refusal(why: &str) -> Unkeyable {
    Unkeyable(why.into())
}

#[cfg(test)]
mod tests;
