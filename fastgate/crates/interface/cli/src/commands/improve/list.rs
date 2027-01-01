//! What there is to change in a project: the entries that the live view's Improve page shows too,
//! and every suggestion that is followed there.

use super::live;
use crate::frame::spec::Failure;
use fastgate_analytics::insights::{self, track};
use fastgate_analyze::{Advice, Aside, Finding, NoTime, Rule, Suggested, Sure};
use fastgate_diag::{
    Diagnostic,
    codes::home::HOME_IO,
    codes::run::{NO_PASS_COUNTS, UNOPENED_INPUTS},
};
use fastgate_status::Tracked;
use fastgate_store::ProjectId;
use serde::Serialize;
use std::path::Path;

/// One followed suggestion with what it says when the newest runs still show it.
#[derive(Serialize)]
pub(super) struct Row {
    #[serde(flatten)]
    pub(super) tracked: Tracked,
    /// What it asks for, which stands behind the name of its target.
    pub(super) to_do: String,
    pub(super) message: Option<String>,
    /// The command that shows more, as an argument vector.
    pub(super) next: Option<Vec<String>>,
    /// How much the runs of the period can win by it at most.
    pub(super) time_ms: Option<u64>,
    /// Why there is no such time, when there is none.
    pub(super) no_time: Option<NoTime>,
}

/// One target and one cause, with the finding that says what they cost and the suggestions that
/// say what can be done.
#[derive(Serialize)]
pub(super) struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) code: Option<&'static str>,
    pub(super) title: String,
    pub(super) target: Option<String>,
    pub(super) kind: Option<String>,
    pub(super) cause: Option<Rule>,
    pub(super) time_ms: Option<u64>,
    pub(super) no_time: Option<NoTime>,
    pub(super) sure: Option<Sure>,
    pub(super) left_out: Option<Aside>,
    /// What the finding says, and the command that shows more of it.
    pub(super) message: Option<String>,
    pub(super) next: Option<Vec<String>>,
    /// The IDs of its suggestions, the one that wins the most first.
    pub(super) suggestions: Vec<String>,
    /// Those of its suggestions that are left out.
    pub(super) others: Vec<String>,
}

/// The runs whose time the suggestions are measured on.
#[derive(Clone, Copy, Serialize)]
pub(super) struct Period {
    pub(super) since_ms: i64,
    pub(super) until_ms: i64,
}

pub(super) struct List {
    pub(super) writes: Vec<fastgate_analyze::WriteAdvice>,
    pub(super) rebuilds: Vec<fastgate_analyze::RebuildAdvice>,
    pub(super) misses: Vec<fastgate_analyze::MissAdvice>,
    pub(super) ram: Vec<fastgate_analyze::RamAdvice>,
    pub(super) period: Period,
    pub(super) changes: Vec<Change>,
    /// How many of them are left out, and why.
    pub(super) left_out: Option<(usize, String)>,
    pub(super) rows: Vec<Row>,
}

impl List {
    /// What the store at `home` knows of the project.
    pub(super) fn of(home: &Path, project: &ProjectId) -> Result<Self, Failure> {
        let followed = match fastgate_analytics::timings::open_reader_at(home)? {
            Some(reader) => track::read(&reader, project.as_str())?,
            None => Vec::new(),
        };
        let snapshot = insights::read(home, project).map_err(|why| {
            let why = format!("the suggestions could not be read: {why}");
            Diagnostic::error(&HOME_IO, why)
        })?;
        let current = snapshot.map(|s| s.suggestions).unwrap_or_default();
        let (improved, (since_ms, until_ms)) = live::read(Some(project.as_str()))?;
        let row = |tracked: Tracked| {
            let found = current.iter().find(|s| track::key(s) == tracked.key);
            let wins = (improved.wins).get(&(project.as_str().to_owned(), tracked.key.clone()));
            let wins = wins.copied().unwrap_or(Err(NoTime::Unknown));
            Row {
                to_do: fastgate_analyze::to_do(&tracked.key),
                message: found.map(|s| s.message.clone()),
                next: found.map(|s| s.next.clone()),
                time_ms: wins.ok(),
                no_time: wins.err(),
                tracked,
            }
        };
        let mut rows: Vec<Row> = followed.into_iter().map(Tracked::from).map(row).collect();
        rows.sort_by_key(|row| (row.tracked.closed(), std::cmp::Reverse(row.time_ms)));
        let suggested = rows.iter().map(|row| row.suggested(project.as_str()));
        let suggested: Vec<Suggested<'_>> = suggested.collect();
        let findings = &improved.worth.first;
        let found: Vec<&Finding> = findings.iter().map(|(finding, _)| finding).collect();
        let advice = fastgate_analyze::advice(&found, &suggested);
        let left_out = fastgate_analyze::left_out(&advice);
        let change = |advice: Advice| {
            let ids = |places: &[usize]| -> Vec<String> {
                let ids = places.iter().map(|at| rows[*at].tracked.id.clone());
                ids.collect()
            };
            let finding = advice.finding.map(|at| &findings[at]);
            Change {
                suggestions: ids(&advice.ways),
                others: ids(&advice.others),
                title: advice.title,
                target: advice.target,
                kind: advice.kind,
                cause: advice.cause,
                code: advice.cause.and_then(code),
                time_ms: advice.wins.and_then(Result::ok),
                no_time: advice.wins.and_then(Result::err),
                sure: advice.sure,
                left_out: advice.aside,
                message: finding.map(|(finding, _)| match finding.rule {
                    Rule::RedAndGreen => finding.evidence.clone(),
                    _ => finding.message.clone(),
                }),
                next: finding.map(|(_, next)| next.clone()),
            }
        };
        Ok(Self {
            writes: improved.writes,
            rebuilds: improved.rebuilds,
            misses: improved.misses,
            ram: improved.ram,
            period: Period { since_ms, until_ms },
            changes: advice.into_iter().map(change).collect(),
            left_out,
            rows,
        })
    }

    pub(super) fn row(&self, id: &str) -> Option<&Row> {
        self.rows.iter().find(|row| row.tracked.id == id)
    }
}

/// The code that the title starts with, for a rule that has one.
fn code(rule: Rule) -> Option<&'static str> {
    match rule {
        Rule::UnopenedRecipe => Some(UNOPENED_INPUTS.id),
        Rule::NeverCounts => Some(NO_PASS_COUNTS.id),
        _ => None,
    }
}

impl Row {
    fn suggested<'a>(&'a self, project: &'a str) -> Suggested<'a> {
        Suggested {
            project,
            key: &self.tracked.key,
            open: !self.tracked.closed(),
            marked: self.tracked.marked(),
            found: self.message.is_some(),
            wins: Some(self.time_ms.ok_or(self.no_time.unwrap_or(NoTime::Unknown))),
        }
    }
}
