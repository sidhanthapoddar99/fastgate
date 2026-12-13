//! A declared inventory comes from the changed-path selector and the tools it is run with.

mod boundary;
mod excludes;
mod explicit;
mod links;
mod listing;
mod managers;
mod verdict_tools;

pub use excludes::{default_excludes, ignored_hints};
pub use listing::Listing;
pub use managers::Which;

use crate::Unkeyable;
use crate::input::{InputKind, InputStamp, recheck_input};
use crate::probe;
use fastgate_base::{
    executable::{candidates, is_executable},
    forbidden,
};
use fastgate_workspace::select::{Compiled, Pattern};
use managers::Program;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    time::Instant,
};

pub struct Request<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    pub compiled: &'a Compiled,
    pub targets: BTreeSet<&'a str>,
    /// The programs the target starts itself. Each must be found, and each is read whole with the
    /// interpreters its scripts name.
    pub tools: &'a [String],
    pub configs: &'a [PathBuf],
    pub search: &'a OsStr,
    pub project: &'a fastgate_workspace::config::project::ProjectFile,
    /// The checkout, when the caller already opened it for this root. Each snapshot still lists
    /// its files, so a file added during the command is seen.
    pub repo: Option<&'a fastgate_workspace::git::Repo>,
    pub around: Around<'a>,
}

/// What a target's runner and the steps it needs add to its declaration.
#[derive(Clone, Copy, Default)]
pub struct Around<'a> {
    /// Programs the target may start, each an input wherever the search path finds it. The places
    /// before it are inputs too, so one that appears there later is a change.
    pub programs: &'a [&'a str],
    /// Globs the runner or a step reads beyond the declaration.
    pub reads: &'a [Pattern],
    /// Globs the steps write before the target starts. A file of theirs that Git ignores is no
    /// input, because what the steps read decides it.
    pub made: &'a [Pattern],
    /// Asks a version manager which file it starts.
    pub which: Option<&'a Which<'a>>,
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

pub struct RunInputs {
    stamps: Vec<InputStamp>,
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

    pub fn verify_verdict_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        if self.stamps != after.stamps {
            return Err(refusal("the declared inputs changed during the command"));
        }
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

    /// Feeds every stamp with its filesystem observation into `hash`, matching everything
    /// [`verify_verdict_unchanged`](Self::verify_verdict_unchanged) compares.
    pub fn feed_verdict_state(&self, hash: &mut sha2::Sha256) {
        use sha2::Digest;
        hash.update((self.stamps.len() as u64).to_le_bytes());
        for stamp in &self.stamps {
            stamp.feed_verdict_state(hash);
        }
    }

    /// Up to `limit` stamped paths whose observed change or modification time is at or after
    /// `boundary` (`(unix_secs, subsec_nanos)`).
    pub fn changed_since(&self, boundary: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for stamp in &self.stamps {
            if out.len() >= limit {
                break;
            }
            if stamp.changed_since(boundary) {
                let path = stamp.key().0.to_path_buf();
                if !out.contains(&path) {
                    out.push(path);
                }
            }
        }
        out
    }
}

/// What a language derives that a target's tests read beyond its declared inputs.
pub struct Derived<'a> {
    /// Absolute folders inside the checkout, such as the packages a Rust target builds. Every
    /// file in them that Git tracks or would add is an input.
    pub folders: &'a [PathBuf],
    /// Absolute files read whole wherever they live, such as Cargo's manifest, lockfile and
    /// configs. Each must exist; a language names an absent one in its facts instead.
    pub files: &'a [PathBuf],
}

/// A portable verdict, with what the language derived when it derived anything, that lists the
/// checkout and stamps each input through `listing`, which other verdicts of the same moment share.
pub fn collect_shared_verdict(
    request: &Request<'_>,
    derived: Option<&Derived<'_>>,
    listing: &Listing<'_>,
    prior: &[InputStamp],
    until: Instant,
) -> Result<RunInputs, Unkeyable> {
    let (folders, files) = derived.map_or((&[][..], &[][..]), |derived| {
        (derived.folders, derived.files)
    });
    let root = fastgate_base::path::canonical(request.root)
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    let folders = inside(&root, folders)?;
    let (repo, inventory) = listing.inventory(&root, request.repo)?;
    let folders = links::linked_folders(&root, folders, listing, &inventory)?;
    boundary::verify_derived_folders(&root, &folders, listing, &inventory)?;
    let mut paths = explicit::paths(request, (&root, until), &repo, &inventory, listing)?;
    paths.extend(
        inventory
            .into_iter()
            .filter(|path| {
                let path = Path::new(path);
                settings(path) || folders.iter().any(|folder| path.starts_with(folder))
            })
            .map(PathBuf::from),
    );
    let configs = || request.configs.iter().cloned();
    let content = paths
        .into_iter()
        .map(|path| request.root.join(path))
        .chain(configs())
        .map(|path| (path, InputKind::Content));
    let exact = verdict_tools::paths(request, until)?
        .into_iter()
        .chain(configs())
        .chain(files.iter().cloned())
        .map(|path| (path, InputKind::NativeContent));
    let inputs = content.chain(exact).chain(tools(request)?);
    let stamps = snapshot(inputs, (request.root, &root), listing, prior, until)?;
    Ok(RunInputs { stamps })
}

/// Each folder as a path relative to the checkout's resolved root; the root itself is empty.
fn inside(root: &Path, folders: &[PathBuf]) -> Result<Vec<PathBuf>, Unkeyable> {
    folders
        .iter()
        .map(|folder| {
            let resolved = fastgate_base::path::canonical(folder)
                .map_err(|_| refusal("a derived input folder could not be resolved"))?;
            let relative = resolved
                .strip_prefix(root)
                .map_err(|_| refusal("a derived input folder lies outside the checkout"))?;
            if forbidden(relative) {
                return Err(refusal("a derived input folder is a private path"));
            }
            Ok(relative.to_owned())
        })
        .collect()
}

/// Stamps each input through `listing`'s per-input cells. Under one lock, a snapshot claims the
/// cells nobody registered yet and collects the already-registered ones. It stamps its owned cells
/// first, then walks the shared ones in reverse from a spread-out start so concurrent snapshots
/// help finish shared inputs instead of queuing behind a slow owner. Each target checks its own
/// `until` before touching a cell, so one target running out of time never fails another.
fn snapshot(
    inputs: impl Iterator<Item = (PathBuf, InputKind)>,
    (requested_root, root): (&Path, &Path),
    listing: &Listing<'_>,
    prior: &[InputStamp],
    until: Instant,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let keys: Vec<(PathBuf, InputKind)> = inputs
        .map(|(path, kind)| {
            let path = match path.strip_prefix(requested_root) {
                Ok(relative) => root.join(relative),
                Err(_) => path,
            };
            (path, kind)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let prior: BTreeMap<_, _> = prior.iter().map(|input| (input.key(), input)).collect();
    let claimed = listing.claim(root, keys);
    let mut stamps = BTreeSet::new();
    for (path, kind, cell) in claimed.owned {
        stamps.insert(stamp_cell(
            root, &path, kind, &cell, listing, &prior, until,
        )?);
    }
    let shared_len = claimed.shared.len();
    if shared_len > 0 {
        let start = reverse_start(shared_len, claimed.turn);
        for offset in 0..shared_len {
            let index = (start + shared_len - offset) % shared_len;
            let (path, kind, cell) = &claimed.shared[index];
            stamps.insert(stamp_cell(root, path, *kind, cell, listing, &prior, until)?);
        }
    }
    Ok(stamps.into_iter().collect())
}

fn stamp_cell(
    root: &Path,
    path: &Path,
    kind: InputKind,
    cell: &listing::StampCell,
    listing: &Listing<'_>,
    prior: &BTreeMap<(&Path, InputKind), &InputStamp>,
    until: Instant,
) -> Result<InputStamp, Unkeyable> {
    probe::remaining(until).map_err(|_| refusal("the declared input check timed out"))?;
    listing.fill_stamp(cell, || {
        let key = path.strip_prefix(root).unwrap_or(path);
        let hint = prior.get(&(key, kind)).copied();
        recheck_input(root, path.to_path_buf(), kind, hint)
            .map(|stamp| stamp.relative_to(root))
            .map_err(|_| refusal("a declared input could not be fingerprinted"))
    })
}

/// Starting index for a reverse walk over `len` shared cells. Turn 0 starts at the far end
/// (`len - 1`) from the owner; later turns split the remaining spans so up to eight concurrent
/// readers do not queue on the same cell.
fn reverse_start(len: usize, turn: usize) -> usize {
    const FRACS: [(usize, usize); 8] = [
        (0, 1),
        (1, 2),
        (1, 4),
        (3, 4),
        (1, 8),
        (5, 8),
        (3, 8),
        (7, 8),
    ];
    let (num, den) = FRACS[turn % FRACS.len()];
    len - 1 - (len * num) / den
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
    let mut names: BTreeSet<&str> = request.around.programs.iter().copied().collect();
    names.extend(request.tools.iter().map(String::as_str));
    for name in names {
        let Some(path) = resolve(request, name, &mut inputs)? else {
            if request.tools.iter().any(|required| required == name) {
                return Err(refusal("a declared command executable was not found"));
            }
            continue;
        };
        executable(&mut inputs, path)?;
    }
    Ok(inputs)
}

/// The program `name` starts for the target: the first one its search path finds, or the one a
/// version manager starts in its place. Each place looked at joins `inputs`.
fn resolve(
    request: &Request<'_>,
    name: &str,
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
) -> Result<Option<PathBuf>, Unkeyable> {
    let (cwd, search) = (request.cwd, request.search);
    for path in candidates(cwd, search, name) {
        if forbidden(&path) {
            continue;
        }
        inputs.insert((path.clone(), InputKind::Metadata));
        if !is_executable(&path) {
            continue;
        }
        match managers::classify(&path, (cwd, search), request.around.which)? {
            Program::Itself => return Ok(Some(path)),
            Program::StandsFor(chosen) => return Ok(Some(chosen)),
            Program::Idle => {}
        }
    }
    Ok(None)
}

fn executable(inputs: &mut BTreeSet<(PathBuf, InputKind)>, path: PathBuf) -> Result<(), Unkeyable> {
    let canonical = fastgate_base::path::canonical(&path)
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
