//! An answer about many runs, before it is text, JSON or a page of the live view: which runs were
//! read and what was found in them. Every view of many runs is made here, so all of them read the
//! same runs for the same words.

use super::args::Asked;
use super::source::Source;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::{self, Day};
use fastgate_analyze::Read;
use serde::Serialize;

pub(super) struct Many<T> {
    pub(super) source: Source,
    pub(super) asked: Asked,
    pub(super) read: Read,
    pub(super) found: T,
}

impl<T: Serialize> Many<T> {
    /// What `find` finds in the runs that the command line asks about, oldest first.
    pub(super) fn of(
        m: &ArgMatches,
        find: impl FnOnce(&[&Command], &Asked) -> T,
    ) -> Result<Self, Failure> {
        let source = Source::open(m)?;
        let asked = Asked::read(&source, m)?;
        let runs: Vec<&Command> = asked.runs.iter().collect();
        let read = Read::of(&runs);
        let found = find(&runs, &asked);
        Ok(Self {
            source,
            asked,
            read,
            found,
        })
    }

    /// The answer as text and, under `name`, as JSON.
    pub(super) fn outcome(&self, name: &str, text: String) -> Outcome {
        Outcome::new()
            .text(text)
            .field("source", &self.source.told)
            .field("period", self.asked.period)
            .field("filter", &self.asked.filter)
            .field("read", &self.read)
            .field(name, &self.found)
    }
}

/// The local days of the runs, from the first to the last.
pub(super) fn days(read: &Read) -> Result<Vec<Day>, Failure> {
    Ok(match read.first_ms.zip(read.last_ms) {
        Some((first, last)) => local_time::days(first, last)?,
        None => Vec::new(),
    })
}
