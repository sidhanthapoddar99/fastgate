//! The inputs of a target: the files it declares or the whole checkout, and the tools it is run
//! with.

mod boundary;
mod excludes;
mod explicit;
mod links;
mod listing;
mod managers;
mod programs;
mod stamps;
mod verdict_tools;
mod whole;

pub use crate::files::Opens;
pub use excludes::{default_excludes, ignored_hints};
pub(crate) use listing::HintKey;
pub use listing::{Hints, Listing, Place};
pub use managers::Which;
pub use programs::search;
pub use stamps::Stamps;
pub use whole::Whole;

use crate::Unkeyable;
use crate::input::{InputKind, InputStamp};
use fastgate_base::forbidden;
use fastgate_workspace::select::{Compiled, Pattern};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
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
    pub around: Around<'a>,
    pub over: Over,
}

/// Which files of the checkout are the target's inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Over {
    /// Those it declares, and those its language derives.
    #[default]
    Declared,
    /// Every file that Git tracks or would add, and the ignored state that the target can see.
    Whole(Sees),
    /// As `Whole`, but only the files that `Declared` lists count by content, with every file
    /// below the folders its language derives; any other file counts by its name. For a target
    /// whose language names what its programs are built from and a table names what they read.
    /// Where `Declared` cannot list its files, the target is keyed as `Whole`.
    Narrowed(Sees),
}

/// Which ignored files a target can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sees {
    /// Any in the checkout: installed packages, build output, and files beside listed ones.
    Everything,
    /// Only build output, and files beside listed ones, in the folders that its language derived.
    Folders,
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
    /// What a check tool opens. `None` for a target that may open any file. No `ignore` rule takes
    /// a file from such a tool, because the tool does not read the config.
    pub opens: Option<&'a Opens>,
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
    whole: Option<Whole>,
}

impl RunInputs {
    pub fn stamps(&self) -> &[InputStamp] {
        &self.stamps
    }

    /// The whole checkout, for a target that declares no inputs.
    pub fn whole(&self) -> Option<&Whole> {
        self.whole.as_ref()
    }

    /// Whether the checkout that the key holds whole lists the regular file at `path`, an absolute
    /// path without links.
    pub fn lists(&self, path: &Path) -> bool {
        self.whole().is_some_and(|whole| whole.holds(path))
    }

    #[cfg(test)]
    pub fn into_stamps(self) -> Vec<InputStamp> {
        self.stamps
    }

    /// Add inputs resolved specifically for this runner.
    pub fn include(&mut self, inputs: impl IntoIterator<Item = InputStamp>) {
        self.stamps.extend(inputs);
        self.stamps.sort_unstable();
        self.stamps.dedup();
    }

    /// What a command wrote until the later look `after`: the files of the checkout that it wrote
    /// again with the content that they had, and each ignored folder or file that moved.
    pub fn written(&self, after: &Self) -> BTreeSet<PathBuf> {
        let both = self.whole.as_ref().zip(after.whole.as_ref());
        both.map(|(whole, after)| whole.written(after))
            .unwrap_or_default()
    }

    /// Nothing moved until the later look `after`. The target may write what it wrote in the run
    /// before, which [`Inputs::written`] gave as `own`, again with the content that it had.
    pub fn verify_verdict_unchanged(
        &self,
        after: &Self,
        own: &BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        match (&self.whole, &after.whole) {
            (Some(whole), Some(after)) => whole.verify_unchanged(after, own)?,
            (None, None) => {}
            _ => {
                return Err(refusal(
                    "the target's inputs were declared during the command",
                ));
            }
        }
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
        if let Some(whole) = &self.whole {
            whole.feed_state(hash);
        }
    }

    /// Up to `limit` stamped paths whose observed change or modification time is at or after
    /// `boundary` (`(unix_secs, subsec_nanos)`).
    pub fn changed_since(&self, boundary: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let mut out = match &self.whole {
            Some(whole) => whole.changed_since(boundary, limit),
            None => Vec::new(),
        };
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
#[derive(Clone, Copy, Default)]
pub struct Derived<'a> {
    /// Absolute folders inside the checkout, such as the packages a Rust target builds. Every
    /// file in them that Git tracks or would add is an input.
    pub folders: &'a [PathBuf],
    /// Absolute files read whole wherever they live, such as Cargo's manifest, lockfile and
    /// configs. Each must exist; a language names an absent one in its facts instead.
    pub files: &'a [PathBuf],
    /// The folders that a key no reads table narrows watches, where `folders` holds narrower ones,
    /// such as Go's modules in place of its packages. A narrowed key that falls back to the whole
    /// checkout watches their ignored files, as the key without a table does.
    pub wide: Option<&'a [PathBuf]>,
}

/// The inputs of a portable verdict, with what the language derived, as `listing` shows them.
/// Other verdicts of the same moment share it.
pub fn collect_shared_verdict(
    request: &Request<'_>,
    derived: &Derived<'_>,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<RunInputs, Unkeyable> {
    let root = fastgate_base::path::canonical(request.root)
        .map_err(|_| refusal("the declared project root could not be resolved"))?;
    if root != listing.root() {
        return Err(refusal("the project moved to another checkout"));
    }
    let (paths, whole) = match request.over {
        Over::Declared => (declared(request, derived, listing, until)?, None),
        Over::Whole(sees) => {
            let whole = Whole::of(request, (derived, sees), listing, until, None)?;
            (BTreeSet::new(), Some(whole))
        }
        Over::Narrowed(sees) => {
            let opened = narrowed(request, derived, listing, until);
            let whole = Whole::of(request, (derived, sees), listing, until, opened)?;
            (BTreeSet::new(), Some(whole))
        }
    };
    let configs = || request.configs.iter().cloned();
    let content = paths
        .into_iter()
        .map(|path| request.root.join(path))
        .chain(configs())
        .map(|path| (path, InputKind::Content));
    let exact = verdict_tools::paths(request, until)?
        .into_iter()
        .chain(configs())
        .chain(derived.files.iter().cloned())
        .map(|path| (path, InputKind::NativeContent));
    let inputs = content.chain(exact).chain(programs::tools(request)?);
    let stamps = stamps::snapshot(inputs, request.root, listing, until)?;
    Ok(RunInputs { stamps, whole })
}

/// What counts by content for a target keyed `Narrowed`: the files `Declared` lists, and every
/// file below the folders its language derives. `None` where they cannot be listed, or where a
/// listed link to a folder sits in one of those folders, leads into one or holds one, so the
/// whole checkout counts.
fn narrowed(
    request: &Request<'_>,
    derived: &Derived<'_>,
    listing: &Listing<'_>,
    until: Instant,
) -> Option<Opens> {
    let files = declared(request, derived, listing, until).ok()?;
    let folders = inside(listing.root(), derived.folders).ok()?;
    let prefix = Path::new(&listing.place.repo.prefix);
    let related = |one: &Path, other: &Path| one.starts_with(other) || other.starts_with(one);
    let linked = |(link, real): &(PathBuf, PathBuf)| {
        let near = |folder: &PathBuf| {
            let folder = prefix.join(folder);
            related(link, &folder) || related(real, &folder)
        };
        folders.iter().any(near)
    };
    if listing.files().folder_links().iter().any(linked) {
        return None;
    }
    let within = crate::files::Within::new(&listing.place.repo.prefix, folders, files);
    Some(Opens {
        within: Some(within),
        ..Opens::default()
    })
}

/// The files that the target declares, and those its language derives, relative to the project.
fn declared(
    request: &Request<'_>,
    derived: &Derived<'_>,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let root = listing.root();
    let folders = inside(root, derived.folders)?;
    let folders = links::linked_folders(root, folders, listing)?;
    boundary::verify_derived_folders(root, &folders, listing)?;
    let mut paths = explicit::paths(request, until, listing)?;
    let listed = listing.inventory().iter().map(Path::new);
    let derived = listed
        .filter(|path| settings(path) || folders.iter().any(|folder| path.starts_with(folder)));
    paths.extend(derived.map(PathBuf::from));
    Ok(paths)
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

fn refusal(why: &str) -> Unkeyable {
    Unkeyable(why.into())
}

#[cfg(test)]
pub(crate) mod tests;
