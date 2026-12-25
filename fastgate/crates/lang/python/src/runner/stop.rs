//! Ends a run early once enough of its failures are certain. The process that met one of them goes
//! on with that file for a while, so the failures near it are known too, and every other one ends
//! after its present case, with its teardowns. The run tells a failure the moment nothing can change
//! it, and does not wait for those ends.

use super::Done;
use super::early::{Early, Found};
use super::over;
use crate::process::{Job, Outcome, Ran, Watch};
use crate::records::Records;
use fastgate_run::{CaseId, CaseResult};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the file of a first failure may go on, so the failures near it show too. A file with
/// hundreds of them says no more than one with a few.
const NEAR: Duration = Duration::from_secs(2);

/// What tells a failure of a file's own from one that a second look may explain.
#[derive(Clone, Copy)]
pub(super) struct Proof<'a> {
    pub records: &'a Records,
    pub root: &'a Path,
    /// The files run in groups. One process alone has the project's own order, so there each
    /// failure is certain.
    pub split: bool,
    /// The files that failed beside a process that ran them too, which may have caused it.
    pub beside: Option<&'a BTreeSet<String>>,
}

impl Proof<'_> {
    /// Whether no second look could explain why `file` failed in this process.
    pub(super) fn holds(&self, job: &Job, ran: &Ran, file: &str) -> bool {
        // pytest loads all files of a process before it runs the first one.
        let loaded = |name: &str| job.takes(name) && self.root.join(name).is_file();
        let lost = |name: &str| ran.unloaded(name) && self.records.owns_failure(name, &loaded);
        let ran_before = |name: &str| ran.before(file).iter().any(|other| other == name);
        let before = |name: &str| ran_before(name) || lost(name);
        let own = || match ran.unloaded(file) {
            true => self.records.owns_failure(file, &loaded),
            false => self.records.owns_failure(file, &before),
        };
        !self.split || !self.beside.is_some_and(|files| files.contains(file)) && own()
    }
}

/// A file with a failure that counted, and the place of its process.
type Red = (usize, String);

/// Where a run that may stop stands.
enum State {
    Runs(Vec<Red>),
    /// Enough failures are certain. The processes of these files go on with them for a while.
    Stops(Vec<Red>, Instant),
}

impl State {
    /// `red` is certain now, and the run ends with the failure that makes `limit` of them. Says
    /// whether this one does.
    fn fails(&mut self, red: Red, limit: usize) -> bool {
        let Self::Runs(reds) = self else {
            return false;
        };
        reds.push(red);
        let ends = reds.len() >= limit;
        if ends {
            *self = Self::Stops(std::mem::take(reds), Instant::now());
        }
        ends
    }

    /// A process died, which ends plain pytest too.
    fn dies(&mut self) {
        if let Self::Runs(reds) = self {
            *self = Self::Stops(std::mem::take(reds), Instant::now());
        }
    }
}

pub(super) struct Stop<'a> {
    jobs: Vec<Job>,
    proof: Proof<'a>,
    /// The place among the workers of each process that ended, for one that takes over from another.
    /// No two run with the same one at once.
    free: Vec<(usize, usize)>,
    /// How many such places there are by now.
    places: usize,
    /// A failure ends the run, or as many as the project's own settings say.
    stops: bool,
    early: Option<Early<'a>>,
    state: State,
    first: Option<CaseId>,
    /// No check of the project's own order runs beside the groups or can still start there, so what
    /// is certain stays so.
    settled: bool,
    /// The certain failures that wait for that, and those to tell now.
    certain: Vec<CaseResult>,
    tell: Vec<CaseResult>,
    /// How many failures of each process were looked at.
    seen: Vec<usize>,
    near: Duration,
}

/// What watching a run gave.
#[derive(Default)]
pub(super) struct Watched {
    /// The jobs with the files that each had in the end, and those that took over from others last.
    pub jobs: Vec<Job>,
    pub found: Found,
    /// The run was told to end, and the first failure that was certain.
    pub stopped: Option<CaseId>,
}

impl<'a> Stop<'a> {
    /// Watches `jobs`, with the check of the project's own order beside them when they are groups.
    pub(super) fn new(jobs: &[Job], proof: Proof<'a>, stops: bool) -> Self {
        let early = proof.split.then(|| Early::new(proof.records, jobs.len()));
        Self {
            jobs: jobs.to_vec(),
            proof,
            free: Vec::new(),
            places: jobs.len(),
            stops,
            early,
            state: State::Runs(Vec::new()),
            first: None,
            settled: !proof.split,
            certain: Vec::new(),
            tell: Vec::new(),
            seen: vec![0; jobs.len()],
            near: NEAR,
        }
    }

    /// Takes what the check gave out of `ran`: the results of `jobs` stay there.
    pub(super) fn watched(self, ran: &mut Vec<Ran>) -> Watched {
        Watched {
            jobs: self.jobs,
            found: self
                .early
                .map_or_else(Found::default, |early| early.found(ran)),
            stopped: self
                .first
                .filter(|_| matches!(self.state, State::Stops(..))),
        }
    }

    fn look(&mut self, place: usize, ran: &Ran) {
        let beside = self.early.as_ref().is_some_and(Early::started);
        // Groups that all run to their end may start that check until the last one ends.
        let waits = !self.stops && !self.settled;
        let Some(job) = self.jobs.get(place).filter(|_| !beside && !waits) else {
            return;
        };
        let limit = ran.limit.map_or(1, |limit| limit as usize);
        for (file, row) in &ran.failed[std::mem::replace(&mut self.seen[place], ran.failed.len())..]
        {
            if !self.proof.holds(job, ran, file) {
                continue;
            }
            self.certain.push(row.clone());
            if self.stops && matches!(self.state, State::Runs(_)) {
                self.first.get_or_insert_with(|| row.id.clone());
                self.settled |= self.state.fails((place, file.clone()), limit);
            }
        }
        if self.settled {
            self.tell.append(&mut self.certain);
        }
    }
}

impl Watch for Stop<'_> {
    fn ended(&mut self, place: usize, ran: &Ran) -> Option<Job> {
        self.look(place, ran);
        if let Outcome::Crashed(cases) = ran.outcome()
            && place < self.jobs.len()
        {
            self.tell.extend(cases.iter().map(|case| ran.died(case)));
            if let Some(case) = cases.first().filter(|_| self.stops) {
                self.first.get_or_insert_with(|| case.id());
                self.state.dies();
            }
        }
        let job = self.jobs.get(place).filter(|job| job.gives);
        self.free.extend(job.and_then(|job| job.worker));
        match self.state {
            State::Runs(_) => self.early.as_mut()?.ended(place, ran),
            State::Stops(..) => None,
        }
    }

    fn until(&mut self, place: usize, ran: &Ran) -> Option<Vec<String>> {
        self.look(place, ran);
        match &self.state {
            State::Stops(reds, since) => {
                let here = |(at, file): &&Red| *at == place && ran.order.last() == Some(file);
                let last = reds
                    .iter()
                    .find(here)
                    .filter(|_| since.elapsed() < self.near);
                Some(last.map(|(_, file)| file.clone()).into_iter().collect())
            }
            State::Runs(_) if place < self.jobs.len() => None,
            State::Runs(_) => self.early.as_mut()?.until(ran),
        }
    }

    fn more(&mut self, all: &mut [&mut Ran], room: &mut dyn FnMut() -> bool) -> Option<Job> {
        let checks = self.early.as_ref().is_some_and(Early::started);
        let gives = self.jobs.iter().any(|job| job.gives);
        if checks || !gives || !matches!(self.state, State::Runs(_)) {
            return None;
        }
        let (place, files) = over::next(all, self.proof.records, room)?;
        let worker = self.free.pop().unwrap_or_else(|| {
            self.places += 1;
            (self.places - 1, self.places)
        });
        let from = &mut self.jobs[place];
        let job = Job {
            mine: Some(files.clone()),
            others: Vec::new(),
            worker: Some(worker),
            ..from.clone()
        };
        *from = from.without(&files).unwrap_or_default();
        self.jobs.push(job.clone());
        self.seen.push(0);
        self.early.iter_mut().for_each(Early::joined);
        Some(job)
    }

    fn told(&mut self) -> Vec<CaseResult> {
        std::mem::take(&mut self.tell)
    }
}

/// What a stopped run left: each case that did not run, and each whose failure is not certain.
/// `None` when a process ended without saying what it left.
pub(super) fn left(proof: Proof<'_>, done: &[Done]) -> Option<Vec<CaseId>> {
    let mut left = Vec::new();
    for (job, ran) in done {
        if ran.outcome() != Outcome::Whole || ran.cut_short() {
            return None;
        }
        left.extend(ran.unrun.iter().cloned());
        let unsure = |(file, _): &&(String, _)| !proof.holds(job, ran, file);
        left.extend(
            ran.failed
                .iter()
                .filter(unsure)
                .map(|(_, row)| row.id.clone()),
        );
    }
    Some(left)
}

#[cfg(test)]
mod tests;
