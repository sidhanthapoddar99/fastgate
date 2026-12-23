//! The inputs of a target: the files of the checkout that it can see, and the tools it is run with.

mod boundary;
mod excludes;
mod explicit;
mod handoff;
mod links;
mod listing;
mod managers;
mod owned;
mod programs;
mod stamps;
mod unowned;
mod verdict_tools;
mod whole;

/// Does Git's collapsed inventory contain a possible input for these reads?
pub fn may_read_ignored(reads: &[fastgate_workspace::select::Pattern], entries: &[String]) -> bool {
    may_read_paths(reads, &[], entries, |_| false)
}

/// Whether one of `globs` spells a path into what Git ignores, from `entries`, Git's listing of
/// ignored paths relative to the project root, with a trailing `/` for a folder listed whole. A
/// glob spells into an ignored folder when its path before the first wildcard lies at or below
/// it: `dist/**` for an ignored `dist/`, but not `web/**` for an ignored `web/node_modules/`. A
/// file Git ignores by name counts where a glob matches it, as `db/*.sql` matches `db/local.sql`.
pub fn spells_ignored(globs: &[Pattern], entries: &[String]) -> bool {
    let Ok(scope) = crate::globs::GlobScope::new(globs) else {
        return true;
    };
    let starts: Vec<&Path> = globs
        .iter()
        .map(|glob| Path::new(crate::globs::literal(&glob.glob)))
        .filter(|start| !start.as_os_str().is_empty())
        .collect();
    entries.iter().any(|entry| {
        let ignored = Path::new(entry.trim_end_matches('/'));
        entry == "/"
            || !entry.ends_with('/') && scope.includes(ignored)
            || starts.iter().any(|start| start.starts_with(ignored))
    })
}

/// A changed file or a collapsed or linked tree may supply an input. The
/// caller knows which untracked entries could lead to a folder.
pub fn may_read_paths<'a>(
    reads: &[Pattern],
    changed: &'a [String],
    entries: impl IntoIterator<Item = &'a String>,
    could_be_tree: impl Fn(&Path) -> bool,
) -> bool {
    let Ok(scope) = crate::globs::GlobScope::new(reads) else {
        return true;
    };
    // The old side of a deletion is absent from the current link index.
    // A changed prefix can have carried every descendant of the glob.
    changed.iter().chain(entries).any(|entry| {
        let path = Path::new(entry.trim_end_matches('/'));
        entry == "/"
            || scope.includes(path)
            || scope.can_contain(path) && (entry.ends_with('/') || could_be_tree(path))
    })
}

pub use crate::files::Opens;
pub use crate::files::preparation::{Preparation, Unindexed};
pub use excludes::{default_excludes, ignored_hints};
pub use explicit::explicit_inputs;
pub use handoff::RunInputsHandoff;
pub(crate) use listing::{HintKey, Scopes};
pub use listing::{Hints, Listing, Place};
pub use managers::{Which, manager_reads};
pub(crate) use owned::Owned;
pub use programs::{program, search};
pub use stamps::Stamps;
pub use unowned::unowned;
pub use verdict_tools::{interpreter, interpreter_chain};
pub use whole::{Created, FoundFiles, IgnoredChange, Outputs, Whole, makes, only_ignored};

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
    pub over: Sees,
}

/// Which ignored files a target can read, beside every file that Git tracks or would add.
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
    /// The files that a command names and Git does not list, relative to the checkout's top. Each
    /// counts by its content, and new names beside it say nothing.
    pub scripts: &'a [PathBuf],
    /// The absolute folders that the target's tools write, named before the first build.
    pub outputs: &'a [PathBuf],
    /// Asks a version manager which file it starts.
    pub which: Option<&'a Which<'a>>,
    /// What a check tool opens. `None` for a target that may open any file. No `ignore` rule takes
    /// a file from such a tool, because the tool does not read the config.
    pub opens: Option<&'a Opens>,
    /// Whether the target may read any file that Git lists in its reach, because its language
    /// cannot name which: its boundaries then count each one, whatever their ignore lists say.
    pub reach_all: bool,
    /// Whether the target counts only what its own boundaries, reads and rules reach, also in a
    /// look that holds more files for the targets beside it.
    pub own: bool,
    /// The steps that start in an environment other than the target's, whose programs are found
    /// as they find them.
    pub elsewhere: &'a [Elsewhere<'a>],
}

/// Where a step that starts in its own environment finds its programs: from the project root, with
/// its own search path and version managers.
#[derive(Clone, Copy)]
pub struct Elsewhere<'a> {
    /// The programs it starts itself. Each must be found, and each is read whole with the
    /// interpreters its scripts name.
    pub tools: &'a [String],
    pub search: &'a OsStr,
    pub which: &'a Which<'a>,
}

impl<'a> Request<'a> {
    /// The request as the step `elsewhere` finds its programs: what it starts itself, and the
    /// programs a command may start without naming them.
    fn elsewhere(&self, elsewhere: &Elsewhere<'a>) -> Self {
        Self {
            root: self.root,
            cwd: self.root,
            compiled: self.compiled,
            targets: self.targets.clone(),
            tools: elsewhere.tools,
            configs: self.configs,
            search: elsewhere.search,
            project: self.project,
            around: Around {
                which: Some(elsewhere.which),
                elsewhere: &[],
                ..self.around
            },
            over: self.over,
        }
    }
}

/// The `targets` and each unit whose work they do, through every step of `covered-by`.
pub fn covered_units<'a>(compiled: &'a Compiled, targets: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let covers = targets.iter().map(|target| compiled.leads().covers(target));
    covers.flatten().flatten().map(String::as_str).collect()
}

/// The globs of the files that select `targets` by the config's `reads`: their own, those of each
/// unit they cover, and what leads to them through another unit. `opens` is what a check tool
/// opens, which already says what its unit reads.
fn config_reads(
    compiled: &Compiled,
    targets: &BTreeSet<&str>,
    opens: Option<&Opens>,
) -> Vec<Pattern> {
    let led = targets
        .iter()
        .filter_map(|target| compiled.leads().to(target));
    let reads = led.flat_map(|led| {
        let beside = led.beside.iter().filter(|_| opens.is_none());
        led.reads.iter().chain(beside)
    });
    reads.cloned().collect()
}

/// What the `parts` targets that run `targets` read and none of their parts names. A listed file
/// among them counts by [`Owned`], which knows whether a part holds it, so these say which
/// ignored files count.
fn suite_reads(compiled: &Compiled, targets: &BTreeSet<&str>) -> Vec<Pattern> {
    let suites = compiled.leads().suites().iter();
    let suites = suites.filter(|suite| owned::runs(suite, targets));
    suites.flat_map(|suite| suite.reads.clone()).collect()
}

/// The globs of the files that `targets`, or a unit that they cover, write again during a run.
fn config_rewrites(compiled: &Compiled, targets: &BTreeSet<&str>) -> Vec<Pattern> {
    let led = targets
        .iter()
        .filter_map(|target| compiled.leads().to(target));
    led.flat_map(|led| led.rewrites.iter().cloned()).collect()
}

pub struct RunInputs {
    stamps: Vec<InputStamp>,
    whole: Whole,
    proof: std::sync::OnceLock<Result<std::sync::Arc<Preparation>, Unkeyable>>,
}

impl RunInputs {
    pub fn stamps(&self) -> &[InputStamp] {
        &self.stamps
    }

    /// The indexed files a target counts, with its watched ignored inputs.
    pub fn whole(&self) -> &Whole {
        &self.whole
    }

    /// Whether the key holds the content of this absolute regular file. A compiler input
    /// outside the boundary needs a separate stamp, even if Git lists it.
    pub fn lists(&self, path: &Path) -> bool {
        self.whole.holds(path)
    }

    #[cfg(test)]
    pub fn into_stamps(self) -> Vec<InputStamp> {
        self.stamps
    }

    /// Add inputs resolved specifically for this runner.
    pub fn include(&mut self, inputs: impl IntoIterator<Item = InputStamp>) {
        self.proof.take();
        self.stamps.extend(inputs);
        self.stamps.sort_unstable();
        self.stamps.dedup();
    }

    /// A hit needs two equal inventories. Publication tolerates newly produced ignored files under
    /// the original input key, and a declared file that the run wrote with what it held.
    pub fn verify_verdict_unchanged(
        &self,
        after: &Self,
        outputs: Option<&mut Outputs>,
    ) -> Result<(), Unkeyable> {
        self.verify_with_names(
            after,
            outputs,
            &|path| crate::files::ignored::visible_path(path, |_| false),
            &|_| None,
        )
    }

    /// The display policy affects only explanations, never comparison or admission.
    pub fn verify_with_names(
        &self,
        after: &Self,
        outputs: Option<&mut Outputs>,
        visible: &dyn Fn(&Path) -> Option<String>,
        advice: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        self.whole
            .verify_unchanged(&after.whole, outputs, visible, advice)?;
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

    /// Whether everything but the ignored files of the checkout is in the later look `now` as it
    /// was, and was not written again. `root` is the project's folder.
    pub fn same_but_ignored(&self, now: &Self, root: &Path) -> bool {
        let [was, later] = [self, now].map(|inputs| {
            let stamps = inputs.stamps.iter();
            let kept = stamps.filter(|stamp| !inputs.whole.ignores(&stamp.path_from(root)));
            kept.collect::<Vec<_>>()
        });
        let same = |(was, now): (&&InputStamp, &&InputStamp)| was.same_observation(now);
        self.whole.same_listed(&now.whole) && was == later && was.iter().zip(&later).all(same)
    }

    /// Feeds every stamp with its filesystem observation into `hash`, matching everything
    /// [`verify_verdict_unchanged`](Self::verify_verdict_unchanged) compares but the stamps of the
    /// folders of declared reads, which [`Self::folder_stamps`] gives.
    pub fn feed_verdict_state(&self, hash: &mut sha2::Sha256) {
        use sha2::Digest;
        hash.update((self.stamps.len() as u64).to_le_bytes());
        for stamp in &self.stamps {
            stamp.feed_verdict_state(hash);
        }
        self.whole.feed_state(hash);
    }

    /// The digest of the stamps of the folders of declared reads, which
    /// [`Self::feed_verdict_state`] leaves out, or `None` with no such folder.
    pub fn folder_stamps(&self) -> Option<[u8; 32]> {
        self.whole.folder_stamps()
    }

    /// Each folder of a declared read with the digest of its stamp, which
    /// [`Self::folder_stamps`] joins. Empty with no such folder.
    pub fn folder_stamp_rows(&self) -> std::collections::BTreeMap<String, String> {
        self.whole.folder_stamp_rows()
    }

    /// Whether an input was written at or after `boundary`, with whatever content.
    pub fn written_since(&self, boundary: (i64, i64)) -> bool {
        self.whole.written_since(boundary)
            || self
                .stamps
                .iter()
                .any(|stamp| stamp.changed_since(boundary))
    }

    /// Up to `limit` stamped paths whose observed change or modification time is at or after
    /// `boundary` (`(unix_secs, subsec_nanos)`).
    pub fn changed_since(&self, boundary: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let mut out = self.whole.changed_since(boundary, limit);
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
    let beside = additional_reads(request, listing, until)?;
    let whole = Whole::of(request, (derived, beside.clone()), listing, until)?;
    let configs = || request.configs.iter().cloned();
    let content = configs().map(|path| (path, InputKind::Content));
    let mut tools = verdict_tools::paths(request, until)?;
    let mut programs = programs::tools(request)?;
    for elsewhere in request.around.elsewhere {
        let request = request.elsewhere(elsewhere);
        tools.extend(verdict_tools::paths(&request, until)?);
        programs.extend(programs::tools(&request)?);
    }
    let exact = tools
        .into_iter()
        .chain(configs())
        .chain(derived.files.iter().cloned())
        .chain(beside.iter().map(|path| listing.files().root().join(path)))
        .map(|path| (path, InputKind::NativeContent));
    let inputs = content.chain(exact).chain(programs);
    let stamps = stamps::snapshot(inputs, request.root, listing, until)?;
    Ok(RunInputs {
        stamps,
        whole,
        proof: Default::default(),
    })
}

/// The files, relative to the checkout's top, that the globs of a step or the reads table name
/// beyond what the config says of the target. Each is stamped on its own, because a look for the
/// target alone leaves out its bytes. A look that has them for a target beside it says the same,
/// so no key depends on what else a run asks for.
fn additional_reads(
    request: &Request<'_>,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let files = listing.files();
    let around = &request.around;
    if around.reads.is_empty() || !(files.is_scoped() || around.own) {
        return Ok(BTreeSet::new());
    }
    let reads = crate::globs::GlobScope::new(around.reads)?;
    let targets = (request.targets.iter().copied(), around.reach_all);
    let alone = listing.alone(request.project, targets, until)?;
    let prefix = &listing.place.repo.prefix;
    let named = files.listed_kinds().filter(|(name, kind)| {
        let own = Path::new(name).strip_prefix(prefix);
        matches!(kind, None | Some(crate::files::Kind::File))
            && own.is_ok_and(|own| reads.includes(own))
    });
    let beside = named.filter(|(name, _)| !alone(name));
    Ok(beside.map(|(name, _)| name.into()).collect())
}

/// The files that the target declares, and those its language derives, relative to the project.
/// No key counts its inputs this way: only the tests of this older way still ask for it.
#[cfg_attr(not(test), expect(dead_code, reason = "only tests still ask for it"))]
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
    Unkeyable::new(why.into())
}

/// The refusal for a lookup, `what`, whose candidate `path` the guarded resolver blocked. It names
/// the rule that fired: a folder in the spelled path whose name fastgate never opens, or else a
/// link on the way that cannot be followed safely. A folder that is private or unreadable is
/// skipped as a miss, never refused, so the text does not blame one.
fn blocked(what: &str, path: &Path) -> Unkeyable {
    let named = path.ancestors().filter(|part| forbidden(part)).last();
    Unkeyable::new(match named {
        Some(folder) => format!(
            "{what} crosses `{}`, a name fastgate never opens because it can hold credentials \
             (`.env`, `.env.<name>` other than `.env.template`, or `.cswap`)",
            folder.display()
        ),
        None => format!(
            "{what} reaches `{}` through a link fastgate cannot follow safely: a link to a name \
             it never opens, a loop, a link it cannot read, or `..` after a missing folder",
            path.display()
        ),
    })
}

#[cfg(test)]
pub(crate) mod tests;
