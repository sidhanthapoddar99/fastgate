//! The files that every part of a gate stands on.
//!
//! A gate is green only for one state of the checkout, so each of its parts must have read the
//! same files. One look at the files before anything is selected and one after each stage of the
//! gate say what moved, whoever moved it: a tool of the gate, a test, another process or a person.
//! A file that moved matters when a part reads it, and then the parts stood on a mixture, so the
//! gate says nothing. A file that no part reads may move at any time.
//!
//! What a stage did itself is told apart from an edit by what ran in it:
//!
//! - Native tools and stored passes write nothing, so there any move of a file is an edit, one that
//!   was undone too.
//! - A command of the project may write a file again with the bytes that it had, so there only
//!   other bytes count.
//! - A test, or a command after the tests, may also leave a file that Git does not track, unless it
//!   is code, and write those that the config names for it. One that a reader's `reads` spell out is
//!   an input like a tracked file, also where Git ignores it. A reader that has a stored pass for
//!   the files as they are now stands on them.

mod judge;
mod recipes;
mod spelled;

use super::plan::Inputs;
use super::supervisor::fault;
use crate::frame::spec::Failure;
use crate::runview::{self, Picked};
use crate::selection::asked::Asked;
use crate::selection::step::Step;
use clap::ArgMatches;
use fastgate_base::hex;
use fastgate_base::started::Mark;
use fastgate_cache::files::Files;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::inputs::snapshot::Snapshot;
use fastgate_lint::run::CommandBaseline;
use fastgate_run::verdict_cache::Answered;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use judge::Judge;
use sha2::{Digest, Sha256};
use spelled::Spelled;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long one look may take. The first look at a checkout reads each of its files, and the looks
/// after it only those that moved.
const LIMIT: Duration = Duration::from_secs(60);

/// What the gate did since the look before.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// It read stored passes for all of its parts.
    Passes,
    /// The native units of the lint and the typecheck rung ran, or were answered.
    Native,
    /// The command units of one of these two did.
    Commands(Step),
    Tests,
    /// The check rung did, whose commands were selected after the tests.
    Check,
}

impl Stage {
    /// Whether the tests began. Until then nothing of the gate writes what a part of it reads.
    fn late(self) -> bool {
        matches!(self, Self::Tests | Self::Check)
    }

    fn said(self) -> String {
        match self {
            Self::Passes => "the run read its stored passes".to_owned(),
            Self::Native => "the lint and typecheck tools ran".to_owned(),
            Self::Commands(rung) => format!("the {} commands ran", rung.name()),
            Self::Tests => "the tests ran".to_owned(),
            Self::Check => "the checks after the tests ran".to_owned(),
        }
    }
}

/// The files as the last look found them, and the parts of the gate that stand on them.
pub(super) struct Ground {
    /// Or why nothing can stand for them, as for a name in Git's list that is no text.
    files: Result<Files, String>,
    spelled: Spelled,
    /// The files as they were before the gate selected anything.
    began: Option<String>,
    /// Whether a file moved since then, one that nobody reads too.
    moved: bool,
    /// Taken before the last look.
    looked: Mark,
    /// What the native units rest on that Git does not list, such as an ignored config.
    beside: Snapshot,
    /// The native units that ran or were answered, each with the names that it watched.
    native: BTreeMap<String, BTreeSet<String>>,
    /// The tests and the command units that did, one selection for each rung.
    commands: Vec<Picked>,
    /// Those that were answered by a kept pass in this gate without running.
    reused: BTreeSet<String>,
    /// Those that the gate will run and has not begun.
    ahead: BTreeSet<String>,
}

/// What the parts of a gate did not all read alike.
pub(super) struct Mixture {
    pub(super) why: Failure,
    /// Whether a file only has another revision, and the bytes that it had.
    pub(super) rewritten: bool,
}

/// Whose gate it is, for the questions about a file that moved.
#[derive(Clone, Copy)]
pub(super) struct Whose<'a> {
    pub(super) args: &'a ArgMatches,
    pub(super) asked: &'a Asked,
    pub(super) inputs: &'a Inputs,
    /// Those of a selection's targets that no stored pass answers for the files as they are now.
    pub(super) unanswered: &'a dyn Fn(&Picked) -> Vec<String>,
}

impl Ground {
    /// Looks at the checkout before the gate selects anything from it.
    pub(super) fn take(loaded: &Loaded, repo: &Repo) -> Result<Self, Failure> {
        let _span = fastgate_base::trace::span("gate_files");
        let home = Home::open(&fastgate_store::locate()?)?;
        let project = runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
        let looked = Mark::now();
        let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
        let until = first_until();
        let files = Results::open_verdict(&home, &project)
            .and_then(|kept| Files::look(repo, kept.folder(), &exclude, until))
            .map_err(|why| why.0);
        // The gate's own readers go on from this listing, and its last look lists again.
        repo.offer_listing();
        let looked_at = files.as_ref();
        let spelled = looked_at.map(|files| Spelled::look(loaded, repo, files));
        let spelled = spelled.unwrap_or_default();
        Ok(Self::on(files, spelled, looked))
    }

    /// The same in the gate's worker, whose starter found the files as `began` says. It looks only
    /// where that look came to an end.
    pub(super) fn take_again(
        loaded: &Loaded,
        repo: &Repo,
        began: Option<&str>,
    ) -> Result<Self, Failure> {
        if began.is_none() {
            let nothing = Spelled::default();
            return Ok(Self::on(Err(String::new()), nothing, Mark::now()));
        }
        let ground = Self::take(loaded, repo)?;
        match &ground.files {
            Ok(_) => Ok(ground),
            Err(why) => Err(unseen(why)),
        }
    }

    fn on(files: Result<Files, String>, spelled: Spelled, looked: Mark) -> Self {
        let began = files.as_ref().map(|files| revision(files, &spelled));
        Self {
            began: began.ok(),
            files,
            spelled,
            moved: false,
            looked,
            beside: Snapshot::default(),
            native: BTreeMap::new(),
            commands: Vec::new(),
            reused: BTreeSet::new(),
            ahead: BTreeSet::new(),
        }
    }

    /// Names the files as they were when the gate began. Two looks at the same files agree. `None`
    /// when nothing stands for them.
    pub(super) fn began(&self) -> Option<&str> {
        self.began.as_deref()
    }

    /// Says so when the gate cannot tell whether a file moves under it. That is rare and no reason
    /// to refuse its work.
    pub(super) fn blind(&self) -> Option<Diagnostic> {
        let why = self.files.as_ref().err()?;
        let why = format!(
            "fastgate could not look at the checkout's files before this run, so it cannot tell \
             whether one changed while the run went on: {why}"
        );
        let note = "a folder of data that no check reads can be left out by `.fastignore`";
        Some(Diagnostic::warning(&lint::INPUT_CHANGED, why).note(note))
    }

    /// Whether every file is as it was when the gate began.
    pub(super) fn still(&self) -> bool {
        !self.moved
    }

    /// Whether a file or the config moved since the last look, whoever reads it.
    pub(super) fn moved(&self, args: &ArgMatches, inputs: &Inputs) -> Result<bool, Failure> {
        let Ok(files) = &self.files else {
            return Ok(false);
        };
        let next = files.next(until()).map_err(|why| unseen(&why.0))?;
        let moved = next.is_some() || self.spelled.moved(&inputs.loaded.root);
        Ok(moved || inputs.same_config(args).is_err())
    }

    /// Counts the units of a native rung among the parts, which rest on `baseline`.
    pub(super) fn stands_on(
        &mut self,
        (loaded, repo): (&Loaded, &Repo),
        baseline: CommandBaseline,
    ) {
        let CommandBaseline {
            identities, units, ..
        } = baseline;
        self.native.extend(units);
        let lists = |name: &str| {
            let top = from_top(loaded, repo, name);
            let files = self.files.as_ref().ok().zip(top);
            files.is_some_and(|(files, path)| files.lists(Path::new(&path)))
        };
        self.beside.join(identities.only(|name| !lists(name)));
    }

    /// Notes that the targets of `picked` run later in this gate.
    pub(super) fn will_run(&mut self, picked: &Picked) {
        self.ahead.extend(picked.targets.iter().cloned());
    }

    /// Counts the targets of `picked` among the parts.
    pub(super) fn runs(&mut self, picked: &Picked) {
        self.ahead.retain(|name| !picked.targets.contains(name));
        self.commands.push(picked.clone());
    }

    /// Records parts answered by kept passes in this gate and any unlisted files matched by their
    /// `reads` globs from the key look.
    pub(super) fn remember(&mut self, loaded: &Loaded, repo: &Repo, answered: &Answered) {
        self.reused.extend(answered.passes.keys().cloned());
        self.watch(loaded, repo, answered);
    }

    /// Watch ignored glob inputs from before confirmation. Only a rung that actually
    /// takes one of these passes counts its files as reused.
    pub(super) fn watch(&mut self, loaded: &Loaded, repo: &Repo, answered: &Answered) {
        if let Ok(files) = &self.files {
            self.spelled
                .remember(loaded, repo, files, &answered.glob_reads);
        }
    }

    /// Looks again at the end of `stage`, and says what the parts did not all read alike.
    pub(super) fn mixture(
        &mut self,
        stage: Stage,
        whose: Whose<'_>,
    ) -> Result<Option<Mixture>, Failure> {
        let _span = fastgate_base::trace::span("gate_files");
        let own = !self.looked.quiet();
        self.looked = Mark::now();
        whose.inputs.same_config(whose.args)?;
        if let Some(why) = self.moved_beside(stage, own, whose.inputs)? {
            return Ok(Some(why));
        }
        let Ok(files) = &self.files else {
            return Ok(None);
        };
        let next = files.next(until()).map_err(|why| unseen(&why.0))?;
        let (root, prefix) = (&whose.inputs.loaded.root, &whose.inputs.repo.prefix);
        let unlisted = self.spelled.next(root, prefix, own);
        if next.is_none() && unlisted.is_empty() {
            return Ok(None);
        }
        self.moved = true;
        let moves = next.map(|(files, moves)| {
            self.files = Ok(files);
            moves
        });
        Judge {
            ground: self,
            stage,
            own,
            whose,
        }
        .mixture(moves.as_ref(), &unlisted)
    }

    /// Whether a file that native units rest on moved where Git does not list it. A command of the
    /// project may write such a file again, and nobody can say whether it holds the bytes it had.
    fn moved_beside(
        &mut self,
        stage: Stage,
        own: bool,
        inputs: &Inputs,
    ) -> Result<Option<Mixture>, Failure> {
        let was = std::mem::take(&mut self.beside);
        self.beside = was.again(&inputs.loaded.root).map_err(fault)?;
        let moved = self.beside.changed_since(&was);
        if (own && stage != Stage::Native) || moved.is_empty() {
            return Ok(None);
        }
        // Git's own rules say for every tool which files there are.
        let rules = |path: &&&str| path.ends_with("info/exclude");
        let found = match moved.iter().find(rules) {
            Some(path) => Some((*path, "a native check".to_owned())),
            None => {
                let rests = judge::rests(inputs, &self.native, &moved, |unit| {
                    self.native.contains_key(unit)
                })?;
                let first = rests.into_iter().next();
                first.map(|(unit, path)| (path, format!("`{unit}`")))
            }
        };
        Ok(found.map(|(path, reader)| Mixture {
            why: mixed(&inputs.loaded, &format!("`{path}`"), &reader, stage).into(),
            rewritten: false,
        }))
    }
}

/// Names the state of the files by the revision of each, so an edit that was undone counts too.
fn revision(files: &Files, spelled: &Spelled) -> String {
    let mut hash = Sha256::new();
    hash.update(spelled.revision());
    hash.update(files.revisions(&|_| true));
    hash.update(files.staged());
    hex::encode(hash.finalize())
}

/// `name` as a path from the checkout's top, or `None` when it lies outside. The native checks name
/// a file from the project's folder, or whole.
fn from_top(loaded: &Loaded, repo: &Repo, name: &str) -> Option<String> {
    let whole = loaded.root.join(name);
    fastgate_base::path::project_path(&repo.top, whole.to_str()?)
}

/// Until when the first look goes on. A test can end it at once.
fn first_until() -> Instant {
    #[cfg(debug_assertions)]
    if std::env::var_os("FG_TEST_GATE_LOOK_LATE").is_some() {
        return Instant::now();
    }
    until()
}

fn until() -> Instant {
    Instant::now() + LIMIT
}

fn unseen(why: &str) -> Failure {
    fault(format!(
        "the run could not look at the checkout's files, so nothing says whether they moved \
         under it: {why}"
    ))
}

fn mixed(loaded: &Loaded, what: &str, reader: &str, stage: Stage) -> Diagnostic {
    let why = format!(
        "{what}, which {reader} reads, changed while {}, so the parts of this run did not all \
         check the same files",
        stage.said()
    );
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    let said = Diagnostic::error(&lint::INPUT_CHANGED, redactor.apply(&why));
    said.note("stop the edits first, because the next run reads every file again")
}
