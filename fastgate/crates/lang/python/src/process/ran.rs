//! What one pytest process reported, read while it runs and judged against how it ended.

use super::child::Ended;
use fastgate_base::process::ending::{crash, signal_name};
use fastgate_run::events::{CaseKey, End, Event, Events, Fault};
use fastgate_run::{CaseId, CaseResult, Reported};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;
use std::time::Instant;

/// pytest's own exits.
const FAILED: i32 = 1;
const BAD_USAGE: i32 = 4;
const NO_CASES: i32 = 5;
/// The exits of `run.py` when there is no pytest to start, or one older than 7.0.
const MISSING: i32 = 97;
const TOO_OLD: i32 = 98;
/// How Python opens the stacks it prints when it dies, and when a case is past its cap.
const DIED: &str = "Fatal Python error";
const PAST_CAP: &str = "Timeout (";

#[derive(Default)]
pub(crate) struct Ran {
    /// Each file in the order its first case started.
    pub order: Vec<String>,
    pub modules: Vec<String>,
    /// Local plugins registered in this process.
    pub plugins: Vec<(PathBuf, [u8; 32])>,
    /// Its files in the order it runs them, when it said so, and how many of the last ones it gave to
    /// other processes.
    pub planned: Vec<String>,
    given: usize,
    /// When the last file of `order` began.
    pub since: Option<Instant>,
    /// The folder in which it claims each file before it starts it.
    pub claims: Option<PathBuf>,
    /// Each file that ended, with the milliseconds it took.
    pub files: BTreeMap<String, f64>,
    /// Every case that passed or skipped itself.
    pub good: Vec<CaseResult>,
    /// Each case that failed, with its file.
    pub failed: Vec<(String, CaseResult)>,
    /// Why the project's settings need one process.
    pub alone: Option<String>,
    /// After how many failures the project's settings end a run.
    pub limit: Option<u32>,
    /// The cases that it was told to leave out.
    pub unrun: Vec<CaseId>,
    pub version: Option<String>,
    pub ended: Ended,
    /// What its stream ended with, and the cases that had not.
    end: Option<Result<End, Fault>>,
    running: Vec<CaseKey>,
}

/// How a process ended, as far as its own results go.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Its end line, its exit and its cases agree.
    Whole,
    /// It died while these cases ran. The files it had finished stand.
    Crashed(Vec<CaseKey>),
    NoPytest(&'static str),
    /// Its results are no evidence.
    Broken(String),
}

impl Ran {
    /// A process whose end line, exit and cases agree.
    #[cfg(test)]
    pub(crate) fn whole(mut self) -> Self {
        let end = serde_json::from_str(r#"{"lines":0,"left":0}"#);
        self.end = Some(Ok(end.expect("an end line")));
        self.ended.exit = Some(i32::from(!self.failed.is_empty()));
        self
    }

    /// A process that ended while this case ran.
    #[cfg(test)]
    pub(crate) fn died_in(file: &str, name: &str) -> Self {
        Self {
            end: Some(Err(Fault::NoEnd)),
            running: vec![CaseKey {
                file: file.to_owned(),
                project: None,
                name: Some(name.to_owned()),
            }],
            ..Self::default()
        }
    }

    /// The process has ended, so its whole stream is there to be judged.
    pub(super) fn finish(
        &mut self,
        events: &mut Events,
        ended: Ended,
        live: &mut dyn FnMut(CaseResult),
    ) {
        self.end = Some(events.finish(&mut |event| self.take(event, live)));
        self.running = events.running().cloned().collect();
        self.ended = ended;
    }

    pub(super) fn take(&mut self, event: Event, live: &mut dyn FnMut(CaseResult)) {
        match event {
            Event::Start(start) => self.version = Some(format!("{} {}", start.tool, start.version)),
            Event::Begin(key) if !self.order.contains(&key.file) => {
                self.order.push(key.file);
                self.since = Some(Instant::now());
            }
            Event::Case(case) => {
                let file = case.key.file.clone();
                let result = case.result();
                if result.reported == Reported::Failed {
                    self.failed.push((file, result));
                } else {
                    live(result.clone());
                    self.good.push(result);
                }
            }
            Event::File(end) if end.finished => drop(self.files.insert(end.file, end.ms)),
            Event::Modules { paths, .. } => self.modules.extend(paths),
            Event::Plugin { path, digest } => {
                if let Some(bytes) = fastgate_base::hex::decode32(&digest) {
                    self.plugins.push((path.into(), bytes));
                }
            }
            Event::Alone { why } => self.alone = Some(why),
            Event::Stops { after } => self.limit = Some(after),
            Event::Order { files } => self.planned = files,
            Event::Unrun { file, names } => self.unrun.extend(names.into_iter().map(|name| {
                let file = file.clone();
                let key = CaseKey {
                    file,
                    project: None,
                    name: Some(name),
                };
                key.id()
            })),
            _ => {}
        }
    }

    pub(crate) fn is_over(&self) -> bool {
        self.end.is_some()
    }

    /// Its files that wait behind the one that runs.
    pub(crate) fn waiting(&self) -> &[String] {
        let now = self.order.last();
        let now = now.and_then(|now| self.planned.iter().position(|file| file == now));
        // One that could make no claim may run a file that it gave away.
        let own = self.planned.len() - self.given;
        let waiting = now.and_then(|now| self.planned.get(now + 1..own));
        waiting.unwrap_or_default()
    }

    /// Gives away its last `count` files, unless it has claimed the first of them already.
    pub(crate) fn give(&mut self, count: usize) -> Option<Vec<String>> {
        let end = self.planned.len() - self.given;
        let first = end.checked_sub(count)?;
        let claim = self.claims.as_ref()?.join(first.to_string());
        File::create_new(claim).ok()?;
        self.given += count;
        Some(self.planned[first..end].to_vec())
    }

    /// The milliseconds of the process beside its files.
    pub(crate) fn start(&self) -> f64 {
        let wall = self.ended.wall.as_secs_f64() * 1000.0;
        (wall - self.files.values().sum::<f64>()).max(0.0)
    }

    /// The files whose first case started before that of `file`.
    pub(crate) fn before(&self, file: &str) -> &[String] {
        let place = self.order.iter().position(|name| name == file);
        &self.order[..place.unwrap_or(0)]
    }

    /// Every file it ran, in their order, and then those of which no case started. A file that skips
    /// itself is one, and the groups stay as they are only while each file is in one.
    pub(crate) fn all_files(&self) -> Vec<String> {
        let silent = self.files.keys().filter(|file| !self.began(file));
        self.order.iter().chain(silent).cloned().collect()
    }

    /// Whether `file` could not be loaded, so none of its cases started.
    pub(crate) fn unloaded(&self, file: &str) -> bool {
        self.failed.iter().any(|(failed, _)| failed == file) && !self.began(file)
    }

    fn began(&self, file: &str) -> bool {
        self.order.iter().any(|name| name == file)
    }

    /// Whether the process planned cases that did not run, though nobody told it to leave them.
    pub(crate) fn cut_short(&self) -> bool {
        matches!(&self.end, Some(Ok(end)) if end.left > 0)
    }

    /// Whether every case that `file` had ran here and none failed.
    pub(crate) fn passes(&self, file: &str) -> bool {
        self.files.contains_key(file) && self.failed.iter().all(|(failed, _)| failed != file)
    }

    /// Reads the end line, the exit and the cases against each other. A process proves something
    /// only when all three agree.
    pub(crate) fn outcome(&self) -> Outcome {
        let exit = self.ended.exit;
        let (failed, all) = (self.failed.len(), self.failed.len() + self.good.len());
        let why = match (&self.end, exit) {
            _ if self.ended.killed => "reached the target's time limit".to_owned(),
            _ if self.ended.left => "left processes running, and fastgate ended them".to_owned(),
            (_, Some(MISSING)) => return Outcome::NoPytest("has no pytest"),
            (_, Some(TOO_OLD)) => return Outcome::NoPytest("has a pytest older than 7.0"),
            (Some(Err(Fault::NoEnd)), _) if !self.running.is_empty() => {
                return Outcome::Crashed(self.running.clone());
            }
            (Some(Ok(_)), Some(0)) if failed == 0 => return Outcome::Whole,
            (Some(Ok(_)), Some(FAILED)) if failed > 0 => return Outcome::Whole,
            // pytest calls it no case when every one it found is left out.
            (Some(Ok(_)), Some(NO_CASES)) if all == 0 || self.only_skipped() => {
                return Outcome::Whole;
            }
            (_, Some(BAD_USAGE)) => "did not take its arguments or settings".to_owned(),
            (Some(Err(fault)), _) => format!("{}: {fault}", how(&self.ended)),
            _ => format!("{}, and {failed} of its cases failed", how(&self.ended)),
        };
        let last: Vec<_> = self.ended.said.lines().rev().take(12).collect();
        let last: String = last
            .into_iter()
            .rev()
            .map(|line| format!("\n  {line}"))
            .collect();
        Outcome::Broken(format!("pytest {why}{last}"))
    }

    fn only_skipped(&self) -> bool {
        let mut good = self.good.iter();
        self.failed.is_empty() && good.all(|row| row.reported == Reported::Skipped)
    }

    /// The row of a case that was running when the process died.
    pub(crate) fn died(&self, case: &CaseKey) -> CaseResult {
        let said = &self.ended.said;
        let slow = said.rfind(PAST_CAP);
        let (reported, why) = match slow {
            Some(_) => (
                Reported::TimedOut,
                "the case ran longer than three times its `case-limit`".to_owned(),
            ),
            None => (
                Reported::Failed,
                format!("pytest {} while this case ran", how(&self.ended)),
            ),
        };
        let mut row = CaseResult::new(case.id(), reported, None);
        row.retries = Some(0);
        row.message = Some(why);
        row.output = said[slow.or_else(|| said.rfind(DIED)).unwrap_or(0)..].to_owned();
        row
    }
}

fn how(ended: &Ended) -> String {
    let code = || ended.exit.map(|exit| format!("exited {exit}"));
    crash(ended.exit, ended.signal)
        .map(|crash| format!("crashed with {crash}"))
        .or_else(|| Some(format!("was ended by {}", signal_name(ended.signal?))))
        .or_else(code)
        .unwrap_or_else(|| "was ended by a signal".to_owned())
}

#[cfg(test)]
mod tests;
