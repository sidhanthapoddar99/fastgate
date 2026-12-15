//! Cases of a target that keep the result of an earlier run, because neither their program nor
//! anything that they opened changed. A runner that starts one process for each case asks a
//! [`Ledger`] for each, and the ledger starts the case, records it, or answers for it.
//!
//! What cannot be told always runs: a case without a record, one that a record cannot hold, and
//! every case on a system that has no recorder.

use crate::case::{CaseId, CaseResult, Replay, Reported};
use fastgate_base::fs::inspect::Identity;
use fastgate_base::{hex, sync::lock};
use fastgate_cache::files::{Files, Thing};
use fastgate_cache::ordinary::{
    Ended, Gathered, Group, Known, Look, Passed, PassedCase, Records, SampleRate, Saw,
};
use fastgate_exec::process::native_case;
use fastgate_opens::{Opened, Seen};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// The program of a case, and what it is started with.
pub struct Starts<'a> {
    pub program: &'a str,
    pub cwd: &'a Path,
    /// What it gets beside the target's environment.
    pub env: &'a [(String, String)],
}

/// What a runner has of a case that it started.
pub struct Ran<E> {
    /// Its result, or why it has none, such as a crash.
    pub row: Result<CaseResult, E>,
    /// What it opened, when the runner was asked to record it.
    pub opened: Option<Result<Opened, String>>,
    /// Something else than its time cap killed it.
    pub killed: bool,
}

/// Starts a case, and records what it opens in the checkout that it is given. An error is one of the
/// machine, which another try would meet again.
pub type Start<'a, E> = dyn Fn(Option<&Path>) -> Result<Ran<E>, E> + 'a;

/// What became of a target's cases, for its report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    /// How many kept their result.
    pub kept: usize,
    /// How many run every time, because no record can hold what they do.
    pub always: usize,
    /// Why the others ran, each reason with how many.
    pub why: BTreeMap<String, usize>,
    /// Why nothing was recorded, when nothing was.
    pub off: Option<String>,
}

impl Told {
    /// Adds what became of another part of the same target.
    pub(crate) fn add(&mut self, other: Self) {
        self.kept += other.kept;
        self.always += other.always;
        for (why, count) in other.why {
            *self.why.entry(why).or_default() += count;
        }
        self.off = self.off.take().or(other.off);
    }

    /// The same with each reason as a person may read it.
    pub(crate) fn shown(mut self, mask: &dyn Fn(&str) -> String) -> Self {
        let why = std::mem::take(&mut self.why);
        for (why, count) in why {
            *self.why.entry(mask(&why)).or_default() += count;
        }
        self
    }

    /// What to add to the reason why the target as a whole ran.
    pub(crate) fn sentence(&self) -> String {
        /// More than these would hide the rest of the note.
        const REASONS: usize = 3;
        if let Some(why) = &self.off {
            return format!(". No case can keep its result, because {why}");
        }
        let cases = |n: usize| match n {
            1 => "1 case".to_owned(),
            n => format!("{n} cases"),
        };
        let mut said = format!(". {} kept their result", cases(self.kept));
        for (why, count) in self.reasons().into_iter().take(REASONS) {
            said.push_str(&format!("; {} ran: {why}", cases(count)));
        }
        said
    }

    /// The reasons with the most cases first.
    pub fn reasons(&self) -> Vec<(&str, usize)> {
        let why = self.why.iter().map(|(why, count)| (why.as_str(), *count));
        let mut why: Vec<_> = why.collect();
        why.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        why
    }
}

/// A kept result that a fresh run did not repeat.
#[derive(Debug)]
pub(crate) struct Wrong {
    pub case: String,
    pub origin: String,
}

/// What one run of a target asks and learns of its cases.
pub struct Ledger {
    /// The checkout's top, resolved. A case that writes below it is never kept.
    root: PathBuf,
    files: Arc<Files>,
    held: Records,
    /// How often a kept result is checked by a fresh run.
    rate: SampleRate,
    budget: Option<Duration>,
    /// Why this machine records nothing.
    off: OnceLock<String>,
    /// When the first case started. A file that changed since can be the work of another case, which
    /// this one may not find the next time.
    began: OnceLock<SystemTime>,
    learned: Mutex<Learned>,
}

#[derive(Default)]
struct Learned {
    gathered: Gathered,
    told: Told,
    wrong: Vec<Wrong>,
}

impl Ledger {
    pub(crate) fn new(
        files: Arc<Files>,
        held: Records,
        (rate, budget): (SampleRate, Option<Duration>),
    ) -> Self {
        let off = OnceLock::new();
        if let Err(why) = native_case::records() {
            let _ = off.set(why.to_owned());
        }
        Self {
            root: files.root().to_owned(),
            files,
            held,
            rate,
            budget,
            off,
            began: OnceLock::new(),
            learned: Mutex::default(),
        }
    }

    /// The result of the case `name`, whose ID is `id`: its earlier one, or that of a run by
    /// `start`, which records what the case opens in the checkout that it is given.
    ///
    /// A case that fails under the recorder runs again without it, and that run decides.
    pub fn run<E>(
        &self,
        starts: &Starts<'_>,
        (id, name): (&CaseId, &str),
        start: &Start<'_, E>,
    ) -> Result<CaseResult, E> {
        let began = *self.began.get_or_init(SystemTime::now);
        let plain = || start(None).and_then(|ran| ran.row);
        let Some(identity) = identity(starts) else {
            self.because("its test program could not be read");
            return plain();
        };
        let program = Group {
            name: starts.program,
            identity: &identity,
        };
        let look = Look::local(&self.files);
        match self.held.ask(&look, program, name) {
            Known::Passed(passed) if self.budget.is_some_and(|budget| took(&passed) > budget) => {
                self.because("its earlier run took longer than its budget");
            }
            // Without random bytes nobody knows which to check, so each is.
            Known::Passed(passed) if self.rate.sample().unwrap_or(true) => {
                return self.check((program, name), (id, passed.origin), &plain);
            }
            Known::Passed(passed) => {
                lock(&self.learned).told.kept += 1;
                return Ok(kept(id, took(&passed)));
            }
            Known::Every(why) => {
                self.always(&why);
                return plain();
            }
            Known::Unfit => {
                self.always("it fails while fastgate records what it opens");
                return plain();
            }
            Known::Open(why) => self.because(&why),
        }
        if self.off.get().is_some() {
            return plain();
        }
        let Ran {
            row,
            opened,
            killed,
        } = start(Some(&self.root))?;
        let green = |row: &CaseResult| matches!(row.reported, Reported::Passed | Reported::Skipped);
        let red = !row.as_ref().is_ok_and(green);
        // No recorder kills a case. The machine did, for its memory, and may do so again.
        if red && killed {
            return row;
        }
        // The recorder may be the cause, also when its record is lost.
        let again = if red { Some(plain()?) } else { None };
        let opened = match opened {
            Some(Ok(opened)) => opened,
            other => {
                let why = other.and_then(Result::err);
                let why = why.unwrap_or_else(|| "nothing was recorded".into());
                let _ = self.off.set(why);
                return again.map_or(row, Ok);
            }
        };
        let learn = |ended| {
            let gathered = &mut lock(&self.learned).gathered;
            gathered.ended(program, name, ended);
        };
        // A failure leaves the older entry, which holds again once the edit is undone.
        if let Some(again) = again {
            if again.reported == Reported::Passed {
                learn(Ended::Unfit);
            }
            return Ok(again);
        }
        let row = row?;
        if let (Reported::Passed, Some(took)) = (row.reported, row.duration) {
            match opened.unsure {
                Some(why) => learn(Ended::Every(why)),
                None => {
                    let gathered = &mut lock(&self.learned).gathered;
                    let seen = opened.seen.into_iter();
                    let saw = seen.map(|seen| gathered.thing(saw(seen))).collect();
                    let (start, cases) = (Some(began), vec![passed(name, took)]);
                    gathered.ended(program, name, Ended::Passed { saw, start, cases });
                }
            }
        }
        Ok(row)
    }

    /// Runs a case that would keep its result, to see that the result holds.
    fn check<E>(
        &self,
        (program, name): (Group<'_>, &str),
        (id, origin): (&CaseId, String),
        plain: &dyn Fn() -> Result<CaseResult, E>,
    ) -> Result<CaseResult, E> {
        self.because("it ran to check the result that it would have kept");
        let row = plain()?;
        let red = matches!(row.reported, Reported::Failed | Reported::TimedOut);
        // An edit meanwhile can be what made it fail.
        let look = Look::local(&self.files);
        if red && self.held.holds_again(&look, program, name) {
            let mut learned = lock(&self.learned);
            learned.gathered.ended(program, name, Ended::Failed);
            learned.wrong.push(Wrong {
                case: id.0.clone(),
                origin,
            });
        }
        Ok(row)
    }

    fn because(&self, why: &str) {
        let why_of = &mut lock(&self.learned).told.why;
        *why_of.entry(why.to_owned()).or_default() += 1;
    }

    fn always(&self, why: &str) {
        lock(&self.learned).told.always += 1;
        self.because(why);
    }

    pub(crate) fn told(&self) -> Told {
        Told {
            off: self.off.get().cloned(),
            ..lock(&self.learned).told.clone()
        }
    }

    /// Stores what the run `origin` learned, with `files` as the checkout is after it, and gives
    /// the kept results that proved wrong. A failure to store costs the next run its time.
    pub(crate) fn keep(self, origin: &str, files: &Files) -> Vec<Wrong> {
        let learned = self.learned.into_inner();
        let learned = learned.unwrap_or_else(std::sync::PoisonError::into_inner);
        if !learned.gathered.is_empty() {
            let is_same = |program: Group<'_>| {
                let now = revision(program.name);
                now.is_some_and(|now| program.identity.starts_with(&now))
            };
            let look = Look::local(files);
            let _ = self.held.keep(learned.gathered, origin, &look, &is_same);
        }
        learned.wrong
    }
}

/// How long a case took that kept its result.
fn took(passed: &Passed) -> Duration {
    let took = passed.cases.first().and_then(|case| case.took);
    took.unwrap_or_default()
}

fn passed(name: &str, took: Duration) -> PassedCase {
    PassedCase {
        id: name.to_owned(),
        skipped: false,
        took: Some(took),
    }
}

fn kept(id: &CaseId, took: Duration) -> CaseResult {
    let mut row = CaseResult::new(id.clone(), Reported::Passed, Some(took));
    row.retries = Some(0);
    row.replayed = Replay::Kept;
    row
}

fn saw(seen: Seen) -> Saw {
    let (thing, missing) = match seen {
        Seen::There(path) => (Thing::Path(path), false),
        Seen::Missing(path) => (Thing::Path(path), true),
        Seen::Names(path) => (Thing::Names(path), false),
    };
    let missing = Some(missing);
    Saw { thing, missing }
}

/// What makes the program the same one, or `None` when nothing is there to start.
fn identity(starts: &Starts<'_>) -> Option<String> {
    let mut hash = Sha256::new();
    let mut add = |part: &[u8]| {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    };
    add(starts.cwd.as_os_str().as_encoded_bytes());
    for (name, value) in starts.env {
        // How many tests of one program run at once. Each runs alone here.
        if name != "RUST_TEST_THREADS" {
            add(name.as_bytes());
            add(value.as_bytes());
        }
    }
    let revision = revision(starts.program)?;
    Some(format!("{revision} {}", hex::encode(hash.finalize())))
}

fn revision(program: &str) -> Option<String> {
    let path = Path::new(program);
    let meta = std::fs::metadata(path).ok()?;
    let identity = Identity::from_path(path, &meta).ok()?;
    serde_json::to_string(&identity).ok()
}
