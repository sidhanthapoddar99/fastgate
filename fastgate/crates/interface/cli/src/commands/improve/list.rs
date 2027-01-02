//! What there is to change in a project: the entries that the live view's Improve page shows too,
//! and every suggestion that is followed there.

use super::live;
use crate::frame::spec::Failure;
use crate::warnings::{self, Warning};
use fastgate_analytics::insights::{self, track};
use fastgate_analyze::{Advice, Aside, Finding, NoTime, Rule, Suggested, Sure};
use fastgate_diag::{
    Diagnostic,
    codes::home::HOME_IO,
    codes::run::{NO_PASS_COUNTS, UNOPENED_INPUTS},
};
use fastgate_status::Tracked;
use fastgate_store::{Home, Located, ProjectId};
use fastgate_workspace::config::IgnoreList;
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

impl Change {
    /// An offline comparison of this checkout, outside the measured findings.
    pub(super) fn shared_features(message: String) -> Self {
        Self {
            title: "Rust tests with extra features in a shared build".to_owned(),
            message: Some(message),
            kind: Some("test".to_owned()),
            target: None,
            code: None,
            cause: None,
            time_ms: None,
            no_time: Some(NoTime::Unknown),
            sure: None,
            left_out: None,
            next: None,
            suggestions: Vec::new(),
            others: Vec::new(),
        }
    }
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
    /// The warnings that every run and gate shows.
    pub(super) warnings: Vec<Warning>,
    /// Every entry, also what nobody has to follow.
    pub(super) rows: Vec<Row>,
}

impl List {
    /// What the store in `located` knows of the project whose checkout is at `root`.
    pub(super) fn of(located: &Located, project: &ProjectId, root: &Path) -> Result<Self, Failure> {
        let home = located.path.as_path();
        let (improved, (since_ms, until_ms)) = live::read(Some(project.as_str()))?;
        // What only reads makes no home.
        if let Some(home) = Home::existing(located)? {
            insights::found(&home, project, live::found(&improved).held())?;
        }
        let followed = warnings::entries(home, project, &IgnoreList::read(root)?)?;
        let snapshot = insights::read(home, project).map_err(|why| {
            let why = format!("the suggestions could not be read: {why}");
            Diagnostic::error(&HOME_IO, why)
        })?;
        let current = snapshot.map(|s| s.suggestions).unwrap_or_default();
        let warnings = warnings::open(&followed);
        let row = |tracked: Tracked| {
            let found = current.iter().find(|s| track::key(s) == tracked.key);
            let wins = (improved.wins).get(&(project.as_str().to_owned(), tracked.key.clone()));
            let wins = wins.copied().unwrap_or(Err(NoTime::Unknown));
            let told = tracked.told.as_ref().map(|told| told.next.clone());
            Row {
                to_do: told.unwrap_or_else(|| fastgate_analyze::to_do(&tracked.key)),
                message: found.map(|s| s.message.clone()),
                next: found.map(|s| s.next.clone()),
                time_ms: wins.ok(),
                no_time: wins.err(),
                tracked,
            }
        };
        let mut rows: Vec<Row> = followed.into_iter().map(row).collect();
        // Those that stand under an entry of the list come first, so that their places hold there.
        rows.sort_by_key(|row| {
            let closed = row.tracked.closed();
            (!row.stands_under(), closed, std::cmp::Reverse(row.time_ms))
        });
        let suggested = rows.iter().take_while(|row| row.stands_under());
        let suggested = suggested.map(|row| row.suggested(project.as_str()));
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
            warnings,
            rows,
        })
    }

    /// How many warnings the project ignores, without the kinds that it ignores whole.
    pub(super) fn ignored(&self) -> usize {
        let rows = self.rows.iter().map(|row| &row.tracked);
        rows.filter(|one| warnings::is_ignored(one)).count()
    }

    /// The entry of a finding.
    pub(super) fn entry(&self, key: &str) -> Option<&Tracked> {
        let mut rows = self.rows.iter().map(|row| &row.tracked);
        rows.find(|one| one.key == key)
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
    /// Whether it is a suggestion of a detector, which the list shows under what it answers. One that
    /// somebody ignores is under nothing.
    fn stands_under(&self) -> bool {
        let of_detector = track::source(&self.tracked.key) == Some(track::Source::Insight);
        of_detector && !self.tracked.is_ignored()
    }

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
