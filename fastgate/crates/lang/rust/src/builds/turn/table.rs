//! The rules of a run's one build turn and its one amount of memory, as pure logic: a table and a
//! request go in, the next table and an answer come out. Nothing here reads a file, a clock or a
//! process, so a test can walk through every order in which work starts, ends and dies.
//!
//! Memory belongs to a row and never to a process. A worker gives back what it holds once it has
//! shown its processes gone. When a worker dies its rows stay, and only the run's coordinator
//! removes them, once it has shown the worker's processes gone.

use fastgate_run::machine::Allowance;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Another version's table is a fault, never an empty one.
pub(super) const VERSION: u32 = 1;

/// What one run's work holds and waits for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
    version: u32,
    allowance: Allowance,
    /// The memory a compiler job is charged.
    job: u64,
    /// The memory a Rust case is charged before the allowance's cap, for which a build leaves room.
    case: u64,
    /// The bytes that each member's cases and other launches hold.
    cases: BTreeMap<String, u64>,
    /// The bytes that each suite of another runner holds for as long as it runs.
    suites: BTreeMap<String, u64>,
    /// The builds that wait for the turn, by the place of their target in the run's order.
    line: BTreeMap<u32, String>,
    /// The targets that the run started and that have not asked for anything yet, by their place.
    /// Any of them may be about to build.
    silent: BTreeMap<u32, String>,
    turn: Option<Turn>,
    /// The most compiler jobs a build may start with now, when the run became narrower than it was
    /// when its workers started.
    most: Option<u32>,
    /// Why nothing of the run may start any more. It never changes back.
    refused: Option<String>,
}

/// The one build that has the turn.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    member: String,
    phase: Phase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
enum Phase {
    /// It waits for its memory. While the suites leave room for one of its jobs, nothing else
    /// starts, so what it waits for comes free.
    Collects,
    /// It runs with this many compiler jobs, whose memory it holds.
    Runs { jobs: u32 },
}

/// What a member of the run asks. A member asks again after [`Answer::Wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask<'a> {
    /// The coordinator starts the member, as number `place` of the run, and it may build.
    Starts { place: u32 },
    /// The member waits for another member's build, so it asks for none itself now.
    Quiet,
    /// The turn and the memory of a build of at most `width` compiler jobs. The first ask puts it
    /// in line at `place`. While it `yields`, a silent target with an earlier place keeps the turn
    /// free, because that one builds first if it asks too.
    Build {
        place: u32,
        width: u32,
        yields: bool,
    },
    /// The build and every process of it are gone, or it no longer waits.
    BuildEnded,
    /// The memory of one launch that takes at most `each` bytes.
    Case { each: u64 },
    /// A launch that was given `bytes` is gone with every process of it.
    CaseEnded { bytes: u64 },
    /// The memory of a suite of `processes` that take at most `each` bytes, or all the run has
    /// when that is less.
    Suite { processes: u32, each: u64 },
    /// The coordinator has shown that every process of the member is gone.
    Gone,
    /// The coordinator could not show that, so the member's memory never comes back.
    Lost { why: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// The compiler jobs of a build, or the bytes a launch or a suite holds now. Zero for what
    /// only gives back.
    Granted(u64),
    /// Not now.
    Wait,
}

impl Table {
    pub(super) fn new(allowance: Allowance, job: u64, case: u64) -> Self {
        Self {
            version: VERSION,
            allowance,
            job,
            case,
            cases: BTreeMap::new(),
            suites: BTreeMap::new(),
            line: BTreeMap::new(),
            silent: BTreeMap::new(),
            turn: None,
            most: None,
            refused: None,
        }
    }

    /// The table of a run that shares `allowance` from now on, which is never less than before.
    pub(super) fn raised(&self, allowance: Allowance) -> Self {
        let mut next = self.clone();
        if allowance.memory > next.allowance.memory {
            next.allowance = allowance;
        }
        next
    }

    pub(super) fn known(&self) -> bool {
        self.version == VERSION
    }

    /// Why nothing of the run may start any more, once that is so.
    pub(super) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The table after `member` asked `ask`, and the answer. An error starts nothing and changes
    /// nothing.
    pub(super) fn next(&self, member: &str, ask: Ask<'_>) -> Result<(Self, Answer), String> {
        let mut next = self.clone();
        // Whatever it asks, it is silent no more.
        next.silent.retain(|_, silent| silent != member);
        let answer = match ask {
            Ask::Starts { place } => {
                next.silent.insert(place, member.to_owned());
                Answer::Granted(0)
            }
            Ask::Quiet => Answer::Granted(0),
            Ask::BuildEnded => next.build_ended(member),
            Ask::CaseEnded { bytes } => next.case_ended(member, bytes)?,
            Ask::Gone => next.gone(member),
            Ask::Lost { why } => {
                next.refused.get_or_insert_with(|| why.to_owned());
                Answer::Granted(0)
            }
            _ if self.refused.is_some() => return Err(self.refused.clone().unwrap_or_default()),
            Ask::Build {
                place,
                width,
                yields,
            } => next.build(member, (place, yields), width)?,
            Ask::Case { each } => next.case(member, each)?,
            Ask::Suite { processes, each } => next.suite(member, processes, each)?,
        };
        Ok((next, answer))
    }

    fn build(
        &mut self,
        member: &str,
        (place, yields): (u32, bool),
        width: u32,
    ) -> Result<Answer, String> {
        // A build of no width still compiles, with one job.
        let width = width.min(self.most.unwrap_or(width)).max(1);
        if self.allowance.memory < self.job {
            let job = self.job >> 20;
            return Err(format!(
                "the run's memory cannot fund one compiler job ({job} MiB)"
            ));
        }
        // Whoever holds the turn left the line; anyone else keeps its own place in it.
        if self.turn.as_ref().is_none_or(|turn| turn.member != member) {
            let waits = self.line.entry(place).or_insert_with(|| member.to_owned());
            if waits != member {
                return Err(format!("two builds wait at place {place}"));
            }
        }
        let earlier = self
            .silent
            .keys()
            .next()
            .is_some_and(|silent| *silent < place);
        let first = self.line.keys().next() == Some(&place);
        if self.turn.is_none() && first && !(yields && earlier) {
            self.line.remove(&place);
            // It waited for them once, so no later build does again.
            self.silent.retain(|silent, _| *silent > place);
            let (member, phase) = (member.to_owned(), Phase::Collects);
            self.turn = Some(Turn { member, phase });
        }
        let jobs = self.build_jobs(width);
        let room = self.allowance.memory.saturating_sub(self.held());
        match &mut self.turn {
            Some(turn) if turn.member == member => match turn.phase {
                // One target builds one thing at a time, so it kept this one itself, because it
                // could not show that build ended.
                Phase::Runs { .. } => {
                    Err("the processes of an earlier build could not be shown to have ended".into())
                }
                Phase::Collects if jobs > 0 && room >= u64::from(jobs) * self.job => {
                    turn.phase = Phase::Runs { jobs };
                    Ok(Answer::Granted(jobs.into()))
                }
                // It waits for the launches that run and never starts narrow because of them,
                // because it could not grow after.
                Phase::Collects => Ok(Answer::Wait),
            },
            _ => Ok(Answer::Wait),
        }
    }

    /// The jobs of a build of at most `width` that fit beside the suites, which stay long.
    fn jobs_beside_suites(&self, width: u32) -> u32 {
        let suites = self.suites.values().sum::<u64>();
        let fit = self.allowance.memory.saturating_sub(suites) / self.job;
        width.min(u32::try_from(fit).unwrap_or(u32::MAX))
    }

    /// The jobs of a build of at most `width`: what the memory holds beside the suites and one case,
    /// so a case can still start beside it, as one that Cargo has linked early. At least one job,
    /// once the suites leave room for that.
    fn build_jobs(&self, width: u32) -> u32 {
        if self.jobs_beside_suites(width) == 0 {
            return 0;
        }
        let suites = self.suites.values().sum::<u64>();
        let one_case = self.allowance.charge(self.case);
        let room = self.allowance.memory.saturating_sub(suites + one_case);
        let fit = u32::try_from(room / self.job).unwrap_or(u32::MAX);
        width.min(fit.max(1))
    }

    /// The table whose builds start with at most `most` compiler jobs from now on.
    pub(super) fn within(&self, most: u32) -> Self {
        Self {
            most: Some(most),
            ..self.clone()
        }
    }

    /// The member whose build runs now, and its compiler jobs.
    pub(super) fn building(&self) -> Option<(&str, u32)> {
        let turn = self.turn.as_ref()?;
        match turn.phase {
            Phase::Runs { jobs } => Some((&turn.member, jobs)),
            Phase::Collects => None,
        }
    }

    /// All the memory that is held now.
    fn held(&self) -> u64 {
        let build = self.building().map_or(0, |(_, jobs)| u64::from(jobs)) * self.job;
        build + self.cases.values().chain(self.suites.values()).sum::<u64>()
    }

    /// Whether `bytes` may be taken now by something that is no build.
    fn free(&self, bytes: u64) -> bool {
        let collects = self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.phase == Phase::Collects);
        !(collects && self.jobs_beside_suites(1) > 0)
            && self.allowance.memory.saturating_sub(self.held()) >= bytes
    }

    fn case(&mut self, member: &str, each: u64) -> Result<Answer, String> {
        let bytes = self.allowance.charge(each);
        if bytes > self.allowance.memory {
            let each = each >> 20;
            return Err(format!(
                "the run's memory cannot fund a launch of {each} MiB"
            ));
        }
        if !self.free(bytes) {
            return Ok(Answer::Wait);
        }
        *self.cases.entry(member.to_owned()).or_default() += bytes;
        Ok(Answer::Granted(bytes))
    }

    fn case_ended(&mut self, member: &str, bytes: u64) -> Result<Answer, String> {
        let held = self.cases.get(member).copied().unwrap_or(0);
        match held.checked_sub(bytes) {
            None => return Err(format!("{bytes} bytes came back that nothing held")),
            Some(0) => drop(self.cases.remove(member)),
            Some(left) => drop(self.cases.insert(member.to_owned(), left)),
        }
        Ok(Answer::Granted(0))
    }

    fn suite(&mut self, member: &str, processes: u32, each: u64) -> Result<Answer, String> {
        if self.suites.contains_key(member) {
            return Err("a suite took its memory twice".into());
        }
        let bytes = self
            .allowance
            .charge(each)
            .saturating_mul(processes.into())
            .min(self.allowance.memory);
        if !self.free(bytes) {
            return Ok(Answer::Wait);
        }
        self.suites.insert(member.to_owned(), bytes);
        Ok(Answer::Granted(bytes))
    }

    fn build_ended(&mut self, member: &str) -> Answer {
        self.turn.take_if(|turn| turn.member == member);
        self.line.retain(|_, waits| waits != member);
        Answer::Granted(0)
    }

    fn gone(&mut self, member: &str) -> Answer {
        self.cases.remove(member);
        self.suites.remove(member);
        self.build_ended(member)
    }
}

#[cfg(test)]
mod tests;
