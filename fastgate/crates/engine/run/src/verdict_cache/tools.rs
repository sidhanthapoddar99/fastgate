//! Runs the questions a language asks its own tools while it keys a pass, in the target's
//! environment and nothing else but the variables that keep rustup and mise from installing what
//! they are asked about, each at most once per phase across concurrent snapshots: once
//! while the run looks passes up, and once again after its commands, before it stores any, unless
//! the answer of the phase before still holds. What a version manager starts is asked once before the
//! commands, also when a second look confirms the first, and once after them, as
//! [`toolset`] says for mise. Only [`missing`] lets a tool install itself. Each
//! `(query, effective_env)` gets one `OnceLock` cell so two threads asking the same question wait
//! for a single tool invocation.

mod agreed;
mod folder;
mod kept;
pub(super) mod managers;
mod mise;
mod missing;
mod shared;
mod toolchain;
pub(super) mod toolset;
mod under;
mod waited;
pub use folder::rustup_deciding_folder;
pub(super) use under::start_wrap;

pub use missing::Told;
use shared::SharedEntry;
pub use shared::SharedMetadata;
pub(super) use shared::{ManagerCheck, env_digest, is_manager_which, manager_answer_digest};
pub use waited::Waited;

use crate::language::{SettledAnswer, Settles, ToolQuery};
use fastgate_base::started::{self, Mark};
use fastgate_cache::declared::Listing;
use fastgate_cache::files::{Files, ignored::Entries};
use fastgate_cache::ordinary::Agreed;
use fastgate_store::CaseKeys;
use kept::{Earlier, Moment};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// How long one question may take. A tool that stalls, such as Cargo waiting on a lock another
/// build holds, makes the target run fresh instead of holding the run. Go's list of a large project
/// reads thousands of folders, which takes half a minute while the disk has none of them at hand.
pub(super) const LIMIT: Duration = Duration::from_secs(60);

/// The most a tool may print. A larger answer is refused, never cut.
const MAX_BYTES: u64 = 32 << 20;

/// How the reason ends when a tool ran to its end and gave no answer, such as a version manager that
/// starts nothing here. Every other reason says the question itself failed.
pub(crate) const NO_ANSWER: &str = "did not succeed";

/// How the reason ends when a tool still ran when its time was over.
const LATE: &str = "did not finish in time";

/// [`LIMIT`]. In a test build, `FG_TEST_ASK_LIMIT_MS` says how long one question may take.
pub fn limit() -> Duration {
    #[cfg(feature = "test-sample")]
    if let Ok(ms) = std::env::var("FG_TEST_ASK_LIMIT_MS") {
        return Duration::from_millis(ms.parse().expect("a number of milliseconds"));
    }
    LIMIT
}

fn choice_query((manager, name): (&Path, &str), cwd: &Path) -> ToolQuery {
    ToolQuery::new(manager.to_string_lossy(), ["which", name], cwd)
}

/// Asks a version manager through `ask` which file it starts for `name` in `cwd`: `None` when it
/// ran to its end and starts none there, an error when the question itself failed.
pub(super) fn manager_choice(
    (manager, name): (&Path, &str),
    cwd: &Path,
    ask: impl FnOnce(&ToolQuery) -> Result<String, String>,
) -> Result<Option<String>, String> {
    match ask(&choice_query((manager, name), cwd)) {
        Ok(path) => Ok(Some(path)),
        Err(why) if why.ends_with(NO_ANSWER) => Ok(None),
        Err(why) => Err(why),
    }
}

/// Asks each version manager from `cwd` with the variables `env`, anew at every call.
pub fn ask_managers<'a>(
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
) -> impl Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a {
    ask_managers_within(cwd, env, LIMIT)
}

/// As [`ask_managers`], with at most `limit` for each manager.
pub(crate) fn ask_managers_within<'a>(
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
    limit: Duration,
) -> impl Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a {
    move |manager, name| manager_choice((manager, name), cwd, |query| run(query, env, limit))
}

type Asked = (ToolQuery, Vec<(OsString, OsString)>);
type AnswerCell = Arc<OnceLock<Result<String, String>>>;
type MiseSafeKey = (String, std::path::PathBuf, Vec<(OsString, OsString)>);

pub(super) fn is_rustup_which(query: &ToolQuery) -> bool {
    shared::is_manager_which(query)
        && Path::new(&query.program)
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|stem| stem.eq_ignore_ascii_case("rustup"))
}

/// Each question's answer, by the question and its effective environment, safe to query from
/// several threads at once.
pub(super) struct Answers {
    keys: CaseKeys,
    /// Taken when this phase began.
    began: Mark,
    places: folder::Places,
    mise_safe: Mutex<BTreeMap<MiseSafeKey, Arc<OnceLock<bool>>>>,
    local: Mutex<BTreeMap<Asked, AnswerCell>>,
    shared: Option<SharedMetadata>,
    /// The `cargo metadata` answers this phase records to hand to workers, or `None` while nobody
    /// asked for them, because recording parses each whole answer and reads every manifest that
    /// it names.
    recorded: Option<Mutex<SharedMetadata>>,
    /// The look at the checkout that this phase's snapshots took.
    moment: Mutex<Moment>,
    /// What the phase before answered, for the questions whose answer it settles.
    earlier: Option<Earlier>,
    /// Questions answered in this phase from `shared` rather than executed locally.
    shared_keys: Mutex<BTreeSet<Asked>>,
    /// Verified tool-probe stamps from this phase, moved into `earlier` on `next_phase()`.
    stamps: Mutex<BTreeMap<Asked, SharedEntry>>,
    /// Set when a coordinator phase ran a probe (such as a script wrapper or container engine)
    /// whose output cannot be stamped, preventing before-snapshot handoff to workers.
    unshareable_probe: AtomicBool,
    /// Version-manager `which` answers recorded by the coordinator so workers importing a
    /// before-snapshot re-verify every manager choice fresh before accepting the handoff.
    manager_checks: Mutex<Vec<ManagerCheck>>,
    /// The questions of a language that a tool did not answer.
    unanswered: missing::Unanswered,
    /// What each `wrap` changes for the programs under it.
    wraps: under::Wraps,
    /// What the run waited for in vain.
    waits: Mutex<waited::Waits>,
    /// How long a question may take that names no time of its own.
    pub(super) limit: Duration,
    /// For which facts mise said what its folders gave.
    agreed: agreed::Marks,
    /// Whether every command ended and a pass rests on what the tools say now.
    after_run: bool,
    #[cfg(test)]
    calls: AtomicUsize,
    #[cfg(test)]
    run_delay: Duration,
}

/// Successful questions in the phase that keyed this target. Borrowing the phase prevents
/// the runner from holding onto its answers when the run starts another one.
pub(crate) struct Probes<'a> {
    answers: &'a Answers,
    effective: &'a [(OsString, OsString)],
    launched: &'a BTreeMap<String, String>,
}

impl super::Run<'_> {
    pub(crate) fn probes(&self, target: &str) -> Option<Probes<'_>> {
        let pending = self.pending.get(target)?;
        Some(Probes {
            answers: &self.answers,
            effective: &pending.environment,
            launched: &pending.launched,
        })
    }
}

impl Probes<'_> {
    /// A pass can leave out volatile variables. A tool must see exactly what it saw before.
    pub(crate) fn get(&self, query: &ToolQuery, env: &BTreeMap<String, String>) -> Option<String> {
        if env != self.launched {
            return None;
        }
        let folded = self.answers.fold_rust_version(query, env);
        let query = folded.as_ref().unwrap_or(query);
        let asked = (query.clone(), self.effective.to_vec());
        if let Some(found) = self
            .answers
            .local
            .lock()
            .ok()?
            .get(&asked)
            .and_then(|cell| cell.get())
            .and_then(|res| res.as_ref().ok())
            .cloned()
        {
            return Some(found);
        }
        self.answers
            .shared
            .as_ref()
            .and_then(|shared| {
                shared.lookup_entry(&self.answers.keys, query, self.effective, self.launched)
            })
            .and_then(|(res, _)| res.ok())
    }
}

impl Answers {
    pub(super) fn new(keys: CaseKeys) -> Self {
        Self {
            keys,
            began: Mark::now(),
            places: folder::Places::default(),
            mise_safe: Mutex::default(),
            local: Mutex::new(BTreeMap::new()),
            shared: None,
            recorded: None,
            moment: Mutex::default(),
            earlier: None,
            shared_keys: Mutex::default(),
            stamps: Mutex::default(),
            unshareable_probe: AtomicBool::new(false),
            manager_checks: Mutex::default(),
            unanswered: missing::Unanswered::default(),
            wraps: under::Wraps::default(),
            waits: Mutex::default(),
            limit: limit(),
            agreed: agreed::Marks::default(),
            after_run: false,
            #[cfg(test)]
            calls: AtomicUsize::new(0),
            #[cfg(test)]
            run_delay: Duration::ZERO,
        }
    }

    pub(super) fn with_root(&mut self, root: std::path::PathBuf) {
        self.places.set_root(root);
    }

    pub(super) fn keys(&self) -> &CaseKeys {
        &self.keys
    }

    /// Looks up a coordinator-recorded `mise env --json` digest for `decides`, while no command
    /// has started in this process.
    pub(in crate::verdict_cache) fn shared_mise_env(
        &self,
        decides: [u8; 32],
    ) -> Option<Option<String>> {
        if !Mark::BEGINNING.quiet() {
            return None;
        }
        let key = fastgate_base::hex::encode(self.keys.for_result(&decides));
        self.shared.as_ref()?.mise_env.get(&key).cloned()
    }

    /// Records a `mise env --json` digest for workers when this phase records shared metadata.
    pub(in crate::verdict_cache) fn record_mise_env(
        &self,
        decides: [u8; 32],
        digest: Option<String>,
    ) {
        if let Some(recorded) = &self.recorded {
            let key = fastgate_base::hex::encode(self.keys.for_result(&decides));
            recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mise_env
                .insert(key, digest);
        }
    }

    pub(super) fn has_unshareable_probe(&self) -> bool {
        self.unshareable_probe.load(Ordering::Relaxed)
    }

    pub(super) fn export_manager_checks(&self) -> Vec<ManagerCheck> {
        self.manager_checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn set_run_delay(&mut self, delay: Duration) {
        self.run_delay = delay;
    }

    pub(super) fn install_shared(&mut self, mut metadata: SharedMetadata) {
        self.unanswered.started_before(&mut metadata.started);
        self.wraps.moved_before(std::mem::take(&mut metadata.moved));
        if !metadata.is_empty() {
            self.shared = Some(metadata);
        }
    }

    pub(super) fn has_shared(&self) -> bool {
        self.shared.is_some()
    }

    /// Records each `cargo metadata` answer of this phase from now on, for a coordinator that
    /// hands them to its workers. The next phase records nothing, because its answers come after
    /// commands ran and are never shared.
    pub(super) fn record_shared(&mut self) {
        self.recorded = Some(Mutex::default());
    }

    /// Clears all cached and inherited probe answers while keeping the store's HMAC key. No command
    /// ran, so a question that the run waited for in vain stays closed.
    pub(super) fn reset(&mut self) {
        self.ask_again();
        self.earlier = None;
    }

    /// Begins confirming matched warm passes without ending the coordinator's recording phase.
    /// Workers using imported metadata reset completely so they ask tools fresh. Local lookups
    /// move all cached answers into `earlier` alongside only sound stamps, so unstamped probes
    /// (such as Go settings) are asked again on confirmation, while sound stamps and settled
    /// questions can verify cleanly.
    ///
    /// What a version manager starts is not asked again. No command ran since the look before, so
    /// its answer names what a run at that moment would have started, and the second look reads the
    /// named program once more.
    pub(super) fn begin_confirmation(&mut self) {
        self.wraps.forget_but_mise();
        let local = self.local.get_mut().unwrap_or_else(PoisonError::into_inner);
        let (managers, local): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(local)
            .into_iter()
            .partition(|((query, _), _)| shared::asks_manager(query));
        if self.has_shared() {
            self.reset();
            self.local = Mutex::new(managers);
            return;
        }
        let moment = std::mem::take(
            self.moment
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let stamps = self
            .stamps
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if !matches!(moment, Moment::Unseen) || !local.is_empty() {
            self.earlier = Earlier::of(moment, local, BTreeSet::new(), stamps, None, true);
        }
        self.local = Mutex::new(managers);
    }

    /// Discards confirmation state after a failed confirmation while keeping coordinator records
    /// captured for unrelated missed siblings intact.
    pub(super) fn discard_confirmation(&mut self) {
        self.wraps.forget();
        self.places.clear();
        self.mise_safe
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.earlier = None;
        self.local
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Begins a new phase if a program started since this one began, and says whether one did.
    pub(super) fn after_commands(&mut self) -> bool {
        let ran = !self.began.quiet();
        if ran {
            self.next_phase();
        }
        ran
    }

    /// Begins a new phase, once commands ran that may have changed a tool: every question is asked
    /// again, but one whose answer this phase's own look at the checkout and other answers settle
    /// may keep it, as [`Self::ask_settled_at`] says. A phase that asked nothing leaves the
    /// answers of the one before, which each use checks again.
    pub(super) fn next_phase(&mut self) {
        self.waits().reopen();
        self.ask_again();
    }

    fn ask_again(&mut self) {
        self.began = Mark::now();
        self.wraps.forget();
        self.places.clear();
        self.mise_safe
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let moment = self
            .moment
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        let local = self.local.get_mut().unwrap_or_else(PoisonError::into_inner);
        let (moment, local) = (std::mem::take(moment), std::mem::take(local));
        let shared = std::mem::take(
            self.shared_keys
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let stamps = std::mem::take(
            self.stamps
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let shared_stamps = self.shared.take();
        if !matches!(moment, Moment::Unseen) || !local.is_empty() {
            self.earlier = Earlier::of(moment, local, shared, stamps, shared_stamps, false);
        }
        self.recorded = None;
    }

    /// Begins the last phase, once every command ended: the passes of the run rest on what the
    /// tools say now, so mise is asked for each program itself, unless one of the marks `agreed`
    /// says that it was, for the same facts.
    pub(super) fn run_ended(&mut self, agreed: Agreed) {
        self.next_phase();
        self.agreed = agreed::Marks::new(agreed);
        self.after_run = true;
    }

    /// The marks that the look after the run rests on, when one of them is new.
    pub(super) fn agreed(&self) -> Option<Agreed> {
        self.agreed.seen()
    }

    /// Notes that a snapshot of this phase took the look `files` at the checkout.
    pub(super) fn look_at(&self, files: &Arc<Files>) {
        let mut moment = self.moment.lock().unwrap_or_else(PoisonError::into_inner);
        moment.see(files);
    }

    pub(super) fn export_shared(&self) -> SharedMetadata {
        let Some(recorded) = &self.recorded else {
            return SharedMetadata::default();
        };
        let mut shared = (recorded.lock().unwrap_or_else(PoisonError::into_inner)).clone();
        shared.started = self.unanswered.started();
        shared.moved = self.wraps.moved();
        shared
    }

    pub(super) fn ask(
        &self,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        env: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        self.ask_within(query, effective, env, self.limit)
    }

    /// Like [`Self::ask`], for a tool that gets `limit` to answer.
    pub(super) fn ask_within(
        &self,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        env: &BTreeMap<String, String>,
        limit: Duration,
    ) -> Result<String, String> {
        self.answer(query, (effective, env), limit, || None)
    }

    /// Like [`Self::ask`], for a snapshot that took the look `files` at the checkout. While no
    /// file of the checkout moved since the phase before, which then made its snapshots under the
    /// same look, and each question of `settled_by` answers what it counts as it did then, the
    /// answer of the phase before is the answer. An empty `settled_by` asks the tool again.
    #[cfg(test)]
    pub(super) fn ask_settled(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        (files, settled_by): (&Arc<Files>, &[Settles]),
    ) -> Result<String, String> {
        let kept = || {
            self.kept(
                query,
                (effective, env),
                (files, settled_by),
                (|| None, &|_, _| false),
                |_, _| Some(SettledAnswer::default()),
            )
        };
        self.answer(query, (effective, env), self.limit, kept)
    }

    /// Like [`Self::ask_settled`], sharing `listing`'s Git-ignored inventory and validating
    /// `answer_rests_on` for the earlier answer.
    pub(super) fn ask_settled_at(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        (listing, settled_by): (&Listing<'_>, &[Settles]),
        answer_rests_on: impl FnOnce(&str, &[(&ToolQuery, &str)]) -> Option<SettledAnswer>,
    ) -> Result<String, String> {
        if !settled_by.is_empty() {
            let needs = {
                let moment = self.moment.lock().unwrap_or_else(PoisonError::into_inner);
                moment.needs_ignored(listing.files())
            };
            if needs && let Ok(entries) = listing.ignored_entries(Instant::now() + LIMIT) {
                let mut moment = self.moment.lock().unwrap_or_else(PoisonError::into_inner);
                moment.record_ignored(listing.files(), entries);
            }
        }
        let ignored = || listing.ignored_entries(Instant::now() + LIMIT).ok();
        // Where it cannot be worked out, everything counts, and the tool is asked again.
        let rules = OnceCell::new();
        let left_out = |path: &str, folder| {
            let rules = rules.get_or_init(|| listing.left_out().ok());
            rules.as_ref().is_some_and(|rules| rules.has(path, folder))
        };
        let kept = || {
            self.kept(
                query,
                (effective, env),
                (listing.files(), settled_by),
                (ignored, &left_out),
                answer_rests_on,
            )
        };
        self.answer(query, (effective, env), self.limit, kept)
    }

    /// The answer of the phase before to `query`, when it still holds.
    fn kept(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        (files, settled_by): (&Arc<Files>, &[Settles]),
        (ignored, left_out): (impl FnOnce() -> Option<Arc<Entries>>, &kept::LeftOut<'_>),
        answer_rests_on: impl FnOnce(&str, &[(&ToolQuery, &str)]) -> Option<SettledAnswer>,
    ) -> Option<String> {
        // A question that settles itself would wait for its own answer.
        let itself = settled_by.iter().any(|by| by.query == *query);
        if settled_by.is_empty() || itself {
            return None;
        }
        let earlier = self.earlier.as_ref()?;
        let asked = |query: &ToolQuery| (query.clone(), effective.to_vec());
        let key = asked(query);
        if earlier.was_shared(&key) {
            return None;
        }
        let answer = earlier.answer(&key, files)?;
        let mut fresh = Vec::with_capacity(settled_by.len());
        for by in settled_by {
            let was = earlier.answer(&asked(&by.query), files)?;
            let now = self.ask(&by.query, effective, env).ok()?;
            if (by.counted)(&now) != (by.counted)(was) {
                return None;
            }
            // A file outside the look could have changed while no file of the checkout did.
            let named = (by.rests_on)(&now)?;
            if !named.iter().all(|path| kept::holds(files, path)) {
                return None;
            }
            fresh.push((&by.query, now));
        }
        let settlers: Vec<(&ToolQuery, &str)> = fresh
            .iter()
            .map(|(q, answer)| (*q, answer.as_str()))
            .collect();
        let rests = answer_rests_on(answer, &settlers)?;
        if !kept::holds_answer(files, earlier.ignored(), ignored, (&rests, left_out)) {
            return None;
        }
        Some(answer.to_owned())
    }

    fn fold_rust_version(
        &self,
        query: &ToolQuery,
        env: &BTreeMap<String, String>,
    ) -> Option<ToolQuery> {
        if !shared::is_foldable_rust_version(query, env) {
            return None;
        }
        let anchor = self.places.rustup_anchor(&query.cwd, env);
        (anchor != query.cwd).then(|| {
            let mut folded = query.clone();
            folded.cwd = anchor;
            folded
        })
    }

    fn answer(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        limit: Duration,
        kept: impl FnOnce() -> Option<String>,
    ) -> Result<String, String> {
        let folded = self.fold_rust_version(query, env);
        let query = folded.as_ref().unwrap_or(query);
        let asked = (query.clone(), effective.to_vec());
        let cell = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(local.entry(asked.clone()).or_default())
        };
        cell.get_or_init(|| {
            if let Some(answer) = kept() {
                return Ok(answer);
            }
            if let Some(earlier) = &self.earlier {
                let current_files = self
                    .moment
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .files()
                    .cloned();
                if let Some(files) = current_files
                    && let Some((outcome, entry)) =
                        earlier.verified_stamp(&self.keys, &asked, query, env, &files)
                {
                    self.stamps
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(asked, entry);
                    return outcome;
                }
            }
            if let Some((outcome, entry)) = self
                .shared
                .as_ref()
                .and_then(|shared| shared.lookup_entry(&self.keys, query, effective, env))
            {
                self.shared_keys
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(asked.clone());
                self.stamps
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(asked, entry);
                return outcome;
            }
            let pre = shared::capture_pre_state(query, env);
            let result = self.told(query, (effective, env), limit);
            if let Some(entry) =
                shared::capture_entry(&self.keys, query, effective, env, &result, pre.as_ref())
            {
                if let Some(recorded) = &self.recorded {
                    recorded
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(entry.clone());
                }
                self.stamps
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(asked, entry);
            } else if self.recorded.is_some() && shared::is_manager_which(query) {
                if let Some(answer_digest) = shared::manager_answer_digest(&self.keys, &result) {
                    let env_digest = shared::env_digest(&self.keys, effective);
                    let mut checks = self
                        .manager_checks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if let Some(existing) = checks.iter().find(|c| {
                        c.program == query.program
                            && c.args == query.args
                            && c.cwd == query.cwd
                            && c.env_digest == env_digest
                    }) {
                        if existing.answer_digest != answer_digest {
                            self.unshareable_probe.store(true, Ordering::Relaxed);
                        }
                    } else {
                        checks.push(ManagerCheck {
                            program: query.program.clone(),
                            args: query.args.clone(),
                            cwd: query.cwd.clone(),
                            env_digest,
                            answer_digest,
                        });
                    }
                } else {
                    self.unshareable_probe.store(true, Ordering::Relaxed);
                }
            } else if self.recorded.is_some() && shared::blocks_before_handoff(query) {
                self.unshareable_probe.store(true, Ordering::Relaxed);
            }
            result
        })
        .clone()
    }

    /// Delegates a version-manager query to its deciding ancestor folder when safe to do so.
    fn delegated(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        limit: Duration,
    ) -> Option<Result<String, String>> {
        if is_rustup_which(query) {
            let anchor = self.places.rustup_anchor(&query.cwd, env);
            if let Some(mut asked) = toolchain::compiler_of(query) {
                asked.cwd = anchor.clone();
                if let Some(program) = self
                    .ask_within(&asked, effective, env, limit)
                    .ok()
                    .and_then(|said| toolchain::beside(query, &said))
                {
                    return Some(Ok(program));
                }
            }
            if anchor != query.cwd {
                let mut folded = query.clone();
                folded.cwd = anchor;
                return Some(self.ask_within(&folded, effective, env, limit));
            }
            return None;
        }
        if mise::lists_configs(query) || mise::is_mise_ls(query) {
            let anchor = self.mise_effective_cwd(&query.program, &query.cwd, (effective, env));
            if anchor != query.cwd {
                let mut folded = query.clone();
                folded.cwd = anchor;
                return Some(self.ask_within(&folded, effective, env, limit));
            }
            return None;
        }
        if mise::is_mise_folders(query) {
            let anchor = self.mise_effective_cwd(&query.program, &query.cwd, (effective, env));
            if anchor != query.cwd {
                let mut folded = query.clone();
                folded.cwd = anchor;
                if let Ok(out) = self.ask_within(&folded, effective, env, limit) {
                    return Some(Ok(out));
                }
            }
        }
        None
    }

    /// What the tool says now. Before a run, the folders that mise lists say which programs it
    /// starts. After it, mise says so itself, and an answer that its folders do not give is an
    /// error, so no pass rests on them. One question for the same facts is enough. Rustup names every
    /// program of a toolchain with one.
    fn told(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        limit: Duration,
    ) -> Result<String, String> {
        if let Some(answer) = self.delegated(query, (effective, env), limit) {
            return answer;
        }
        let folders = toolset::folders_of(query)
            .and_then(|asked| self.ask_within(&asked, effective, env, limit).ok());
        let given = folders.and_then(|folders| Some((toolset::given(query, &folders)?, folders)));
        let mark = match &given {
            Some((given, _)) if !self.after_run => return given.clone(),
            Some((given, folders)) => self.mark(query, (given, folders), (effective, env), limit),
            None => None,
        };
        if let (Some(mark), Some((given, _))) = (&mark, &given)
            && self.agreed.holds(mark)
        {
            return given.clone();
        }
        if given.is_some() {
            let anchor = self.mise_effective_cwd(&query.program, &query.cwd, (effective, env));
            if anchor != query.cwd {
                let mut folded = query.clone();
                folded.cwd = anchor;
                return self.ask_within(&folded, effective, env, limit);
            }
        }
        let question = shared::key_digest(&self.keys, query, effective);
        let late = reason(query, LATE);
        let before = self.waits().in_vain(&question, &late);
        if let Some(said) = before {
            self.unanswered.tell(&late, Told::by_a_tool(&late, said));
            return Err(late);
        }
        #[cfg(test)]
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.run_delay.is_zero() {
                std::thread::sleep(self.run_delay);
            }
        }
        let began = Instant::now();
        let answer = run_with(query, env, &fastgate_base::env::ASK_ONLY, limit);
        let answer = answer.map_err(|Failed { why, said }| {
            if why == late {
                // A busy machine can make a tool slower than a short time of its own.
                let again = limit < self.limit;
                let (asked, time) = ((question, &why[..]), (began, Instant::now()));
                self.waits().note(asked, time, (said.words(env), again));
            }
            self.unanswered.tell(&why, Told::of(&why, &said, env));
            why
        });
        match given.and_then(|(given, _)| toolset::differs(query, &given, &answer)) {
            Some(why) => Err(why),
            None => {
                if let Some(mark) = mark.filter(|_| !toolset::failed(&answer)) {
                    self.agreed.add(mark);
                }
                answer
            }
        }
    }
}

/// What the tool of `query` prints in the environment `env` alone, within `limit`. A toolchain proxy
/// is kept from installing what the question names, so a pinned toolchain that is not installed
/// gives no answer and never a download.
pub fn run(
    query: &ToolQuery,
    env: &BTreeMap<String, String>,
    limit: Duration,
) -> Result<String, String> {
    run_with(query, env, &fastgate_base::env::ASK_ONLY, limit).map_err(|failed| failed.why)
}

/// A question without an answer.
struct Failed {
    why: String,
    said: missing::Said,
}

/// The reason that stands for the answer to `query`, which ends with `why`.
fn reason(query: &ToolQuery, why: &str) -> String {
    format!("`{} {}` {why}", query.program, query.args.join(" "))
}

/// The start of `query` in the environment `env` alone, with its stderr in `stderr`.
fn command(
    query: &ToolQuery,
    env: &BTreeMap<String, String>,
    stderr: Option<&std::fs::File>,
) -> Command {
    let stderr = stderr.and_then(|file| file.try_clone().ok());
    let mut command = Command::new(&query.program);
    command
        .args(&query.args)
        .current_dir(&query.cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stderr(stderr.map_or_else(Stdio::null, Stdio::from));
    command
}

/// As [`run`], with the variables `over` in place of those that keep a tool from installing itself.
fn run_with(
    query: &ToolQuery,
    env: &BTreeMap<String, String>,
    over: &[(&str, &str)],
    limit: Duration,
) -> Result<String, Failed> {
    let _tools = fastgate_base::trace::span("cache_tool_probe");
    let stderr = tempfile::tempfile().ok();
    let said = || stderr.as_ref().map(missing::Said::read).unwrap_or_default();
    // Mise reads the files with variables to list its config files, and may quote them. The name of
    // one that it does not trust holds nothing of them.
    let quotes = mise::lists_configs(query);
    let failed = |why: &str| Failed {
        why: reason(query, why),
        said: if quotes {
            said().only_untrusted()
        } else {
            said()
        },
    };
    let mut command = command(query, env, stderr.as_ref());
    command.envs(over.iter().copied());
    use fastgate_base::launch::{self, Unanswered};
    let (status, bytes) = started::asking(|| launch::bounded(&mut command, MAX_BYTES, limit))
        .map_err(|why| {
            failed(match why {
                Unanswered::NotStarted => "could not start",
                Unanswered::NoOutput => "gave no output",
                Unanswered::Late => LATE,
                Unanswered::Stopped => "was ended with the run",
                Unanswered::NotWaited => "could not be waited for",
                Unanswered::Unreadable => "output could not be read",
                Unanswered::TooLong => "printed more than the key reads",
            })
        })?;
    if !status.success() {
        let too_old = quotes && mise::is_too_old(status, &said());
        return Err(failed(if too_old { mise::TOO_OLD } else { NO_ANSWER }));
    }
    String::from_utf8(bytes).map_err(|_| failed("printed text that is not UTF-8"))
}

/// The folder to ask a target's tools from, chosen once per look. A step that the target needs
/// may make its `cwd`, so until it does the nearest folder above that exists answers: it holds
/// every config file a tool finds by walking up, and an answer asked there is kept under that
/// folder, never under `cwd`. A target with no steps, or a `cwd` that is there, asks in `cwd`.
pub(super) fn asked_from(cwd: &Path, prepared: bool) -> &Path {
    let absent = |dir: &Path| matches!(dir.try_exists(), Ok(false));
    if !prepared || !absent(cwd) {
        return cwd;
    }
    cwd.ancestors()
        .skip(1)
        .find(|dir| !absent(dir))
        .unwrap_or(cwd)
}

#[cfg(test)]
mod tests;
