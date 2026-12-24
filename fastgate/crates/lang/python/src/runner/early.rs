//! The project's own order, checked in one process while other groups still run. It starts where
//! the first group with a failure in doubt ended, so the run never has more processes than it
//! planned.
//!
//! A pass in it counts as one after the groups does. A failure may come from the groups beside it,
//! so it counts only in a file that began after the last of them had ended. With any other failure
//! the whole check is dropped and ends at once, and one that runs alone takes its place.

use crate::process::{Job, Outcome, Ran};
use crate::records::Records;
use std::collections::BTreeSet;

/// What the check gave, once all groups have ended.
#[derive(Default)]
pub(super) struct Found {
    /// The process in the project's own order, when all it says can be trusted.
    pub ran: Option<Ran>,
    /// The files that failed in a group while the check ran beside it.
    pub beside: BTreeSet<String>,
}

pub(super) struct Early<'a> {
    records: &'a Records,
    /// The number of groups, and how many of them still run.
    groups: usize,
    left: usize,
    /// The files that the project's own order must decide.
    until: Vec<String>,
    started: bool,
    useless: bool,
    /// The files the process had begun when the last group ended.
    begun: Option<BTreeSet<String>>,
    beside: BTreeSet<String>,
}

impl<'a> Early<'a> {
    pub(super) fn new(records: &'a Records, groups: usize) -> Self {
        Self {
            records,
            groups,
            left: groups,
            until: Vec::new(),
            started: false,
            useless: false,
            begun: None,
            beside: BTreeSet::new(),
        }
    }

    /// One more group runs, with files that waited in another. None does after the check has
    /// started, so the check has the last place of all.
    pub(super) fn joined(&mut self) {
        self.groups += 1;
        self.left += 1;
    }

    /// Whether the check has started, so a file that fails now may only want what the check holds.
    pub(super) fn started(&self) -> bool {
        self.started
    }

    /// Takes the check out of what the run gave: the groups' results stay there.
    pub(super) fn found(self, ran: &mut Vec<Ran>) -> Found {
        let check = ran.split_off(self.groups.min(ran.len())).pop();
        let sound = |ran: &Ran| !self.useless && ran.outcome() == Outcome::Whole;
        Found {
            ran: check.filter(sound),
            beside: self.beside,
        }
    }

    /// Whether the check has a failure that another process may have caused.
    fn doubts(&mut self, ran: &Ran) -> bool {
        if self.left > 0 {
            return !ran.failed.is_empty();
        }
        let begun = self
            .begun
            .get_or_insert_with(|| ran.order.iter().cloned().collect());
        // A file that could not be loaded never began, and was read before any other ran.
        let late = |file: &String| ran.order.contains(file) && !begun.contains(file);
        !ran.failed.iter().all(|(file, _)| late(file))
    }

    /// One more group has ended.
    fn group(&mut self, ran: &Ran) {
        self.left -= 1;
        // The files that a dead process left run next, so the groups are not over yet.
        self.useless |= ran.outcome() != Outcome::Whole;
        for (file, _) in &ran.failed {
            if self.started {
                self.beside.insert(file.clone());
            }
            let known = self.records.files.get(file);
            // A file that has passed before runs again with the files it passed with, which is
            // shorter.
            let passed = known.is_some_and(|record| record.passed);
            let before = |name: &str| ran.before(file).iter().any(|other| other == name);
            let own = passed || self.records.owns_failure(file, &before);
            if !own && !self.until.contains(file) {
                self.until.push(file.clone());
            }
        }
    }

    /// A process of the run ended. Gives the check to start in its place, when there is one to run.
    pub(super) fn ended(&mut self, place: usize, ran: &Ran) -> Option<Job> {
        if place >= self.groups {
            self.useless |= self.doubts(ran);
            return None;
        }
        self.group(ran);
        // After the last group there is nothing to run beside.
        if self.started || self.useless || self.until.is_empty() || self.left == 0 {
            return None;
        }
        self.started = true;
        Some(Job {
            stops: true,
            ..Job::default()
        })
    }

    /// The files after which the check is to end, once that is known.
    pub(super) fn until(&mut self, ran: &Ran) -> Option<Vec<String>> {
        self.useless |= self.doubts(ran);
        if self.useless {
            return Some(Vec::new());
        }
        (self.left == 0).then(|| self.until.clone())
    }
}

#[cfg(test)]
mod tests;
