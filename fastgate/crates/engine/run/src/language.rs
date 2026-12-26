//! What a language crate adds to a run: its runner, and the hooks the session calls for the
//! targets that runner runs. The CLI registers each language crate in a [`Languages`], so this
//! crate names no language and a new one is one crate the CLI registers.

use crate::case::CaseId;
use crate::contract::{Runner, Schedule};
use crate::machine::Share;
use crate::placement::Placement;
use fastgate_workspace::config::Run;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// A folder of the project in fastgate's home, made when first asked for.
pub type Folder<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

/// The memory one test process of a language needs, and what a message calls that process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseMemory {
    pub bytes: u64,
    pub what: &'static str,
}

/// For a runner that searches `PATH` itself, such as for its interpreter: why it must not start
/// `name` from `cwd`, because fastgate leaves the folder that holds it first out of the `PATH` of
/// a target whose own `env` is `run_env`. The run then refuses rather than start another copy.
pub fn hidden_program(
    root: &Path,
    cwd: &Path,
    run_env: &BTreeMap<String, String>,
    name: &str,
) -> Option<String> {
    fastgate_base::search_path::refused((root, cwd), run_env, name)
}

/// Why a runner must not use `folder`, such as an active virtual environment, when its path holds
/// a name fastgate never opens.
pub fn hidden_folder(what: &str, folder: &Path) -> Option<String> {
    use fastgate_base::search_path::{RENAME, never_opened};
    fastgate_base::forbidden(folder).then(|| {
        format!(
            "{what} names `{}`, and {}. {RENAME}",
            folder.display(),
            never_opened(folder)
        )
    })
}

/// One question a language asks its own tool while it keys a pass: the program, its arguments and
/// the folder it runs in. The session runs it in the target's environment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ToolQuery {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

impl ToolQuery {
    /// Own a complete question so the same program, arguments and folder can key its answer.
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
        cwd: impl Into<PathBuf>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: cwd.into(),
        }
    }
}

/// The words of a target's process: its `wrap`, then `argv`.
pub(crate) fn wrapped<'w>(
    wrap: &'w [String],
    argv: impl IntoIterator<Item = &'w String>,
) -> Vec<String> {
    wrap.iter().chain(argv).cloned().collect()
}

/// How a runner starts its language's tool, beside the target's own environment. A question about
/// the tool is asked the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStart {
    /// The variables it sets that can decide what starts, such as `CI`, with which mise takes a
    /// config file that nobody trusted yet.
    pub env: &'static [(&'static str, &'static str)],
    /// Whether this start lets a version manager install a tool that is missing.
    pub installs: bool,
}

impl Default for ToolStart {
    fn default() -> Self {
        Self {
            env: &[],
            installs: true,
        }
    }
}

impl ToolStart {
    /// The environment `launched` of a target, and the part `effective` of it that names a
    /// question, with the variables of this start.
    pub(crate) fn around(
        &self,
        (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    ) -> (Vec<(OsString, OsString)>, BTreeMap<String, String>) {
        let own = |name: &OsString| self.env.iter().any(|(own, _)| name == own);
        let mut effective = effective.to_vec();
        effective.retain(|(name, _)| !own(name));
        let set = self.env.iter();
        effective.extend(set.clone().map(|(name, value)| (name.into(), value.into())));
        let mut launched = launched.clone();
        launched.extend(set.map(|&(name, value)| (name.to_owned(), value.to_owned())));
        (effective, launched)
    }
}

/// A question whose answer settles the answer of another one together with the checkout's files,
/// and the part of its answer that does, such as settings without one that names a new temporary
/// folder each time.
#[derive(Debug, Clone)]
pub struct Settles {
    pub query: ToolQuery,
    pub counted: fn(&str) -> String,
    /// The files that its answer names and that the settled answer rests on too, such as the file
    /// that names the modules, or `None` when that cannot be told. The settled answer is kept only
    /// while the look at the checkout holds each of them.
    pub rests_on: fn(&str) -> Option<Vec<PathBuf>>,
}

/// Checkout paths that a previously settled tool answer rests on.
#[derive(Clone)]
pub struct SettledAnswer {
    /// Plain files that must be held by the checkout's look (neither external nor Git-ignored).
    pub files: Vec<PathBuf>,
    /// Folders inside the checkout that must hold no unexpected Git-ignored entries at either the
    /// earlier or current observation.
    pub folders: Vec<PathBuf>,
    /// Build-output folders (such as `GOCACHE`) excluded from the ignored-entry check.
    pub outputs: Vec<PathBuf>,
    /// Files and folders inside the checkout in which every entry counts, whatever the two rules
    /// below say of it.
    pub whole: Vec<PathBuf>,
    /// Whether a Git-ignored entry relative to a watched folder (with `is_folder`) cannot affect
    /// this language's tool answer. Defaults to skipping nothing.
    pub skip_ignored: fn(&str, bool) -> bool,
    /// Whether an unhashed (omitted-by-scope) checkout path under a watched folder can affect this
    /// language's tool answer. Defaults to treating every omitted path as relevant.
    pub omitted_affects: fn(&str) -> bool,
}

impl Default for SettledAnswer {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            folders: Vec::new(),
            outputs: Vec::new(),
            whole: Vec::new(),
            skip_ignored: |_, _| false,
            omitted_affects: |_| true,
        }
    }
}

/// Runs a language's question and gives what the tool printed. Questions may be asked from several
/// threads at once.
pub type Ask<'a> = dyn Fn(&ToolQuery) -> Result<String, String> + Sync + 'a;

/// The absolute paths Git lists below an absolute folder in this snapshot.
pub type Listed<'a> = dyn Fn(&Path) -> Vec<PathBuf> + 'a;

/// What a passing run of a target depends on beyond its declared inputs, as its language derives
/// it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PassInputs {
    /// Absolute folders inside the checkout. Every file in them that Git tracks or would add is an
    /// input.
    pub folders: Vec<PathBuf>,
    /// Output roots named by the build tool. Generated files there are not
    /// observed as undeclared inputs. Explicit and tracked inputs still count.
    pub build_outputs: Vec<PathBuf>,
    /// The one of `build_outputs` that the tool marks as a cache when it makes the folder, and what
    /// it writes into the mark. The run writes it too where it makes the folder first.
    pub build_mark: Option<(PathBuf, &'static str)>,
    /// Absolute files, read whole wherever they live. One that is not there counts by its absence,
    /// so a file that appears while the target runs keeps no pass.
    pub files: Vec<PathBuf>,
    /// What no file holds, such as the compiler's version report or the settings files found
    /// absent, in a stable order.
    pub facts: Vec<Fact>,
    /// The folder of the virtual environment whose packages the target loads.
    pub python: Option<PathBuf>,
    /// Which files that Git ignores the target can read.
    pub ignored: Ignored,
    /// Advisory for the first fresh invocation in a checkout. It never enters the pass key.
    pub warning: Option<String>,
    /// Whether the target may read any file that Git lists in its reach, because the language
    /// cannot name which, such as a Rust doc macro under another name. The key then counts every
    /// one, as an `include` of every path in its boundaries would.
    pub whole_reach: bool,
    /// Which build gives the target its tests in this run, where its language can tell. `None` when
    /// a pass of either may answer, and for a target with one build.
    pub tests_from: Option<TestsFrom>,
}

/// Which build gives a target its tests in one run, for a target that builds alone in some runs and
/// together with others in the rest. The two can give one test different answers, so a pass answers
/// only a run that makes its build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TestsFrom {
    /// The build of the target's own packages.
    OwnBuild,
    /// The one build of its whole group.
    GroupBuild,
    /// The group's build where the run's build folder already holds it, else its own. A run looks
    /// for passes before it has that folder, so no pass answers.
    HeldBuild,
}

/// A named value that a pass rests on and no file holds. A language says what the value is when it
/// makes the fact, because nobody can tell later.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fact {
    name: String,
    value: String,
}

impl Fact {
    /// A value that anyone may read: the path of a file or a program, a version that a tool reports,
    /// a digest, or a name from the config, such as a preset, a build type or a target, but never
    /// the words of a command, nor a value from the environment or a settings file that is more
    /// than one path.
    pub fn plain(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }

    /// A value that a person set in the environment or in a settings file. It can hold a
    /// credential, so only its digest is kept, and no file, note or message can show it. A path of
    /// the checkout at `root` in it counts alike in every worktree.
    pub fn set_by_a_person(name: impl Into<String>, value: &str, root: &Path) -> Self {
        Self::plain(name, fastgate_cache::ordinary::text_digest(value, root))
    }

    /// The size and the time of a file that may hold a credential, so nobody opens it. `None` when
    /// there is none.
    pub fn unopened(name: impl Into<String>, file: &Path) -> Option<Self> {
        let meta = file.metadata().ok()?;
        Some(Self::plain(name, size_and_time(&meta)))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The value, or the digest of one that a person set.
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// What tells a file from an edited one without a look inside.
pub fn size_and_time(meta: &Metadata) -> String {
    let time = meta.modified().ok();
    let time = time.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    format!("{} {}", meta.len(), time.unwrap_or_default().as_nanos())
}

impl From<Fact> for (String, String) {
    fn from(Fact { name, value }: Fact) -> Self {
        (name, value)
    }
}

/// Which Git-ignored files a key has to watch, such as an installed dependency or a built folder.
/// Git names no such file, so a key without them can serve an old pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Ignored {
    /// Any in the checkout.
    #[default]
    Everything,
    /// Only those in [`PassInputs::folders`], because the language's tool reads the others from
    /// nowhere. So an install for another language costs the target no pass.
    OwnPackages,
}

/// How a test tool uses a file above its tests, by the file's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// It may read each one, so the key counts each one.
    Read,
    /// The same, for a file that may hold a credential: it counts by its size and time.
    Unopened,
    /// [`Language::pass_inputs`] or the build finds those that it reads. An edit to another one asks
    /// for the key again, and the key is the same.
    Found,
}

/// Which files that the settings of one target lead to count beside its boundary.
pub struct Outside<'a> {
    /// Whether the target's boundary holds a file.
    pub held: &'a dyn Fn(&Path) -> bool,
    /// The files that count where they stood, although they are gone.
    pub gone: &'a BTreeSet<PathBuf>,
}

/// One language's runner and the session hooks for the targets it runs.
pub trait Language: Sync {
    /// Whether this language runs the target.
    fn runs(&self, run: &Run) -> bool;

    /// The runner of a target this language runs, admitting its cases by `schedule`; `None` for
    /// a target it does not run.
    fn runner<'a>(&'a self, run: &'a Run, schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>>;

    /// The folder that the target's runner builds in and keeps to itself until its last test has
    /// ended, so two targets with one folder cannot run at once. `None` when it keeps none, or
    /// when nobody can tell. `env` gives the environment the target's programs get.
    fn build_folder(
        &self,
        _root: &Path,
        _run: &Run,
        _env: &dyn Fn() -> Option<BTreeMap<String, String>>,
    ) -> Option<PathBuf> {
        None
    }

    /// How the test tool uses a file named `name` in the folder where it starts, in one of its
    /// tests, or in any folder above those. `None` for a file that is no setting of it.
    fn setting(&self, _name: &str) -> Option<Setting> {
        None
    }

    /// Every place that the texts of `settings` name for a tool that starts in `cwd`, whether or not
    /// a file is there. The texts alone decide it, so nobody asks twice for the same ones.
    fn named_in(&self, _settings: &BTreeSet<PathBuf>, _cwd: &Path) -> BTreeSet<PathBuf> {
        BTreeSet::new()
    }

    /// The files that `places` lead to and that the target's boundary does not hold, such as a
    /// set-up file.
    fn led_to(&self, _places: &BTreeSet<PathBuf>, _asked: &Outside<'_>) -> BTreeSet<PathBuf> {
        BTreeSet::new()
    }

    /// The memory one test process needs, when the target's width is sized by memory rather
    /// than by the share's threads alone.
    fn case_memory(&self) -> Option<CaseMemory> {
        None
    }

    /// Apply grant limits before both lookup and launch. This must be free of side effects
    /// because a verified pass can answer without starting the runner.
    fn limit_env(&self, _share: &dyn Share, _queue_job: bool, _env: &mut BTreeMap<String, String>) {
    }

    /// Prepare launch-only resources such as the tool's own cache folders.
    fn prepare_env(
        &self,
        _run: &Run,
        _env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        Ok(())
    }

    /// Whether a case runs only inside its package's documentation pass, so it has no
    /// neighbours a failure investigation could rerun beside it.
    fn is_doc(&self, _id: &CaseId) -> bool {
        false
    }

    /// The variables an isolated environment keeps from fastgate's own, because the language's
    /// toolchain is found through them.
    fn inherited_env(&self) -> &'static [&'static str] {
        &[]
    }

    /// Prefixes of variables the language's tools set under names a shell cannot export. The
    /// launcher passes them to the command through `env` after the guard instead.
    fn unexported_env(&self) -> &'static [&'static str] {
        &[]
    }

    /// How the runner of the target starts the tool that `pass_inputs` asks.
    fn tool_start(&self, _run: &Run) -> ToolStart {
        ToolStart::default()
    }

    /// Whether the runner looks its program up itself, before the target's `wrap` starts it by its
    /// path, so what the `wrap` sets leads it nowhere else.
    fn finds_outside_wrap(&self) -> bool {
        false
    }

    /// What a pass of the target depends on beyond its declared inputs, so the pass is reused
    /// only while all of it holds: `None` when the language offers no such proof, an error when
    /// it cannot be sure. `env` is the environment the target's programs get, as its `wrap` leaves
    /// it, or the one that the `wrap` gets for a language that [`Self::finds_outside_wrap`]. `ask`
    /// runs one of the language's own tools as its programs run and gives what it printed.
    fn pass_inputs(
        &self,
        _root: &Path,
        _run: &Run,
        _env: &BTreeMap<String, String>,
        _ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        None
    }

    /// As [`Self::pass_inputs`], with the current listing for languages that discover
    /// a folder of inputs while reading the sources.
    fn listed_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
        _listed: Option<&Listed<'_>>,
    ) -> Option<Result<PassInputs, String>> {
        self.pass_inputs(root, run, env, ask)
    }

    /// Files a read audit can account for even when external state forbids reusing a pass.
    /// Only the diagnostic run, which never takes or stores a pass, may use this answer.
    fn audit_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
        listed: &Listed<'_>,
    ) -> Option<Result<PassInputs, String>> {
        self.listed_inputs(root, run, env, ask, Some(listed))
    }

    /// The questions that settle the answer to `query`, one that `pass_inputs` asks, together with
    /// the checkout's files: while no file of the checkout came, went or changed, and the counted
    /// part of each answer is the same, `query` answers the same. A run then keeps that answer
    /// from before its commands to after them. Empty for a question that is asked again each time.
    fn settled_by(&self, _query: &ToolQuery) -> Vec<Settles> {
        Vec::new()
    }

    /// Drops cached external build-folder state before a confirmation look.
    fn refresh_builds(&self) {}

    /// Checkout paths that an earlier `answer` to `query` rests on, given the fresh answers of its
    /// settling questions and an `ask` hook for any follow-up tool query (such as `go mod edit -json`).
    /// `None` means the answer cannot be vouched for and must be asked again.
    fn settled_answer(
        &self,
        _query: &ToolQuery,
        _answer: &str,
        _settlers: &[(&ToolQuery, &str)],
        _ask: &Ask<'_>,
    ) -> Option<SettledAnswer> {
        Some(SettledAnswer::default())
    }
}

/// Where a target's build outputs go. One crate decides it for every target, because the build
/// cache a run is admitted to is one per run.
pub trait Builds: Sync {
    /// The placement of the target's outputs. `cache` is the RAM build cache or the lane the run
    /// has, or why it has neither; `entry` makes one folder below a RAM cache.
    fn placement(
        &self,
        root: &Path,
        run: &Run,
        cache: &Placement,
        entry: &dyn Fn(&Path) -> Result<(), String>,
    ) -> Placement;
}

/// The language crates the CLI registered for one run.
#[derive(Default)]
pub struct Languages<'a> {
    pub go_flags: crate::session::GoFlags,
    languages: Vec<&'a dyn Language>,
    builds: Option<&'a dyn Builds>,
    pub(crate) resources: Option<(
        &'a fastgate_workspace::config::Loaded,
        &'a dyn crate::session::ResourceGrant,
    )>,
    /// The grant that this process works under, by its ID. All its parts share what the recipes
    /// made under it.
    pub(crate) grant: Option<String>,
}

impl<'a> Languages<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a language. The first language that runs a target owns it.
    pub fn with(mut self, language: &'a dyn Language) -> Self {
        self.languages.push(language);
        self
    }

    /// Sets the crate that places every target's build outputs.
    pub fn with_builds(mut self, builds: &'a dyn Builds) -> Self {
        self.builds = Some(builds);
        self
    }

    pub fn with_resources(
        mut self,
        loaded: &'a fastgate_workspace::config::Loaded,
        grant: &'a dyn crate::session::ResourceGrant,
    ) -> Self {
        self.resources = Some((loaded, grant));
        self
    }

    /// Names the grant that this process works under.
    pub fn under(mut self, grant: Option<String>) -> Self {
        self.grant = grant;
        self
    }

    /// The language that runs the target, if any.
    pub fn of(&self, run: &Run) -> Option<&'a dyn Language> {
        self.languages
            .iter()
            .copied()
            .find(|language| language.runs(run))
    }

    /// Tells every language to re-read cached external build-folder state on the next look.
    pub(crate) fn refresh_builds(&self) {
        for language in &self.languages {
            language.refresh_builds();
        }
    }

    /// The memory one test process of the target needs, when its language sizes it.
    pub fn case_memory(&self, run: &Run) -> Option<CaseMemory> {
        self.of(run).and_then(|language| language.case_memory())
    }

    /// The case a zero width cannot fund: the target's own language's, else the first registered
    /// language's, so the message names a size whichever runner the target has.
    pub fn unfunded_case(&self, run: &Run) -> Option<CaseMemory> {
        self.case_memory(run).or_else(|| {
            self.languages
                .iter()
                .find_map(|language| language.case_memory())
        })
    }

    /// Whether any language marks the case as one of its documentation cases.
    pub fn is_doc(&self, id: &CaseId) -> bool {
        self.languages.iter().any(|language| language.is_doc(id))
    }

    /// Every language's inherited variables.
    pub fn inherited_env(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.languages
            .iter()
            .flat_map(|language| language.inherited_env().iter().copied())
    }

    /// How the target's runner starts its language's tool.
    pub(crate) fn tool_start(&self, run: &Run) -> ToolStart {
        self.of(run)
            .map_or_else(ToolStart::default, |language| language.tool_start(run))
    }

    /// Whether the target's runner looks its program up before the target's `wrap`.
    pub(crate) fn finds_outside_wrap(&self, run: &Run) -> bool {
        self.of(run)
            .is_some_and(|language| language.finds_outside_wrap())
    }

    /// What the target's language adds to its declared inputs for this snapshot.
    pub(crate) fn snapshot_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
        audit: bool,
        listed: &Listed<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let language = self.of(run)?;
        if audit {
            language.audit_inputs(root, run, env, ask, listed)
        } else {
            language.listed_inputs(root, run, env, ask, Some(listed))
        }
    }

    /// The questions that settle the answer to `query` for the target, from its own language.
    pub fn settled_by(&self, run: &Run, query: &ToolQuery) -> Vec<Settles> {
        self.of(run)
            .map_or_else(Vec::new, |language| language.settled_by(query))
    }

    /// Checkout paths that an earlier `answer` to `query` rests on, from its own language.
    pub fn settled_answer(
        &self,
        run: &Run,
        query: &ToolQuery,
        answer: &str,
        settlers: &[(&ToolQuery, &str)],
        ask: &Ask<'_>,
    ) -> Option<SettledAnswer> {
        self.of(run)?.settled_answer(query, answer, settlers, ask)
    }

    /// Every language's unexported variable prefixes.
    pub fn unexported_env(&self) -> Vec<&'static str> {
        self.languages
            .iter()
            .flat_map(|language| language.unexported_env().iter().copied())
            .collect()
    }

    /// Where the target's build outputs go; on disk when no crate manages builds.
    pub fn placement(&self, root: &Path, run: &Run, cache: &Placement) -> Placement {
        match self.builds {
            Some(builds) => builds.placement(root, run, cache, &entry_dir),
            None => Placement::Disk("no managed build directory".into()),
        }
    }
}

/// A folder below the home's build cache, made the way the home makes its own entries.
fn entry_dir(path: &Path) -> Result<(), String> {
    fastgate_store::entry_dir(path)
        .map(drop)
        .map_err(|error| error.cause)
}
