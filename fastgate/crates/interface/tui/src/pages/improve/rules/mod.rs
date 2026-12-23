//! What is worth a change, worked out from the document. Every rule looks at the last 7 days,
//! and says nothing when the document does not prove its case.

pub(crate) mod reuse;
mod slower;
mod stored;
mod unused;

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::speed::{Change, SpeedRow, speed_rows};
use crate::model::sum::Sum;
use crate::model::totals::{Range, Window, covered, days, outcomes, total, wholes};
use crate::pages::RowKey;
use fastgate_status::{Commands, InsightProject, Tracked};
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(super) const WEEK: Range = Range::Week;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Evidence {
    /// Measured on the target itself.
    Strong,
    /// Worked out from how other targets do.
    Fair,
}

impl Evidence {
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Strong => "strong",
            Self::Fair => "fair",
        }
    }
}

/// One unit of a project, as Speed names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) project: String,
    pub(super) kind: String,
    pub(super) target: String,
}

impl Unit {
    fn of(r: &SpeedRow) -> Self {
        Self {
            project: r.project.clone(),
            kind: r.kind.clone(),
            target: r.target.clone(),
        }
    }
}

/// What to run to find out more. After the line in `add`, when there is one.
pub(super) struct Try {
    pub(super) command: String,
    /// The worktree it must run in. `None`: the folder in view.
    pub(super) folder: Option<PathBuf>,
    pub(super) says: &'static str,
}

#[derive(Default)]
pub(super) struct Saved {
    /// Milliseconds a day.
    pub(super) time: Option<u64>,
    /// Bytes a day.
    pub(super) bytes: Option<u64>,
    /// Bytes, one time.
    pub(super) once: Option<u64>,
}

/// A stored suggestion's history, which `x` moves on.
#[derive(Clone)]
pub(super) struct Followed {
    /// The project's ID, as the store names it.
    pub(super) project: String,
    pub(super) tracked: Tracked,
}

pub(super) struct Suggestion {
    pub(super) key: RowKey,
    /// What to change.
    pub(super) change: String,
    /// The target, as `harbor · api`, or the folder.
    pub(super) place: String,
    /// The project's name, when it belongs to one.
    pub(super) project: Option<String>,
    /// The target, or the worktree of a folder.
    pub(super) test: String,
    /// How often it was seen and what, in a few words: `12 full runs · 1.5s → 4.9s`.
    pub(super) seen: Option<String>,
    /// Its history and status, for a suggestion the project's own analysis stored.
    pub(super) followed: Option<Followed>,
    /// Why nothing says what it saves, when nothing does.
    pub(super) unknown: Option<&'static str>,
    pub(super) unit: Option<Unit>,
    pub(super) saves: Saved,
    /// What all its runs take in a day now, in milliseconds, as measured.
    pub(super) now: Option<u64>,
    pub(super) evidence: Evidence,
    pub(super) why: String,
    pub(super) worked: Option<String>,
    pub(super) first: Option<Try>,
    /// The folder to look at, for a suggestion that is no command.
    pub(super) folder: Option<String>,
    /// Where the line that allows reuse must be added.
    pub(super) add: Option<String>,
    /// The danger, and what more there is to know of it.
    pub(super) careful: Option<(&'static str, &'static str)>,
}

impl Suggestion {
    /// A suggestion that only says something.
    fn new(rule: &str, unit: &Unit, place: String, change: String) -> Self {
        let Unit {
            project,
            kind,
            target,
        } = unit;
        Self {
            key: RowKey(format!("improve:{rule}:{project}:{kind}:{target}")),
            change,
            place,
            project: None,
            test: target.clone(),
            seen: None,
            followed: None,
            unknown: None,
            unit: Some(unit.clone()),
            saves: Saved::default(),
            now: None,
            evidence: Evidence::Strong,
            why: String::new(),
            worked: None,
            first: None,
            folder: None,
            add: None,
            careful: None,
        }
    }
}

/// What the rules share.
pub(super) struct Week<'a> {
    pub(super) cx: &'a Cx<'a>,
    pub(super) c: &'a Commands,
    pub(super) speed: Vec<SpeedRow>,
    /// The days that were counted.
    pub(super) days: u32,
    /// What all runs take and write in a day.
    pub(super) time: u64,
    pub(super) written: Sum,
    /// The projects that ran and have no stored suggestions.
    pub(super) missing: Result<Vec<String>, Gap>,
}

impl<'a> Week<'a> {
    pub(super) fn of(cx: &'a Cx<'a>) -> Result<Self, Gap> {
        let c = cx.commands()?;
        let project = cx.scope.project.as_deref();
        let w: Window = WEEK.window();
        let time = wholes(c, project, w).total_ms();
        let count = covered(c, &cx.facts.time, w);
        let speed = speed_rows(c, project, WEEK);
        Ok(Self {
            cx,
            c,
            missing: not_analysed(cx, &speed),
            speed,
            days: count,
            time: time / u64::from(count),
            written: total(days(c, project, w)).written,
        })
    }

    /// The runs of these days, those that were stopped too.
    pub(super) fn ran(&self) -> u64 {
        let went = outcomes(self.c, self.cx.scope.project.as_deref(), WEEK.window());
        went.runs() + went.interrupted
    }

    /// So much of a day when it happened so often in these days.
    fn a_day(&self, each: f64, times: u64) -> u64 {
        (each * times as f64 / f64::from(self.days)).round() as u64
    }

    /// What the target took on a day of these, as it was measured over all of its runs.
    fn takes(&self, r: &SpeedRow) -> u64 {
        r.totals.wall_ms / u64::from(self.days)
    }

    fn place(&self, unit: &Unit) -> String {
        let project = self.cx.facts.names.project(&unit.project);
        format!("{project} · {}", unit.target)
    }

    fn speed_of(&self, project: &str, kind: &str, target: &str) -> Option<&SpeedRow> {
        let mut rows = self.speed.iter();
        rows.find(|r| r.project == project && r.kind == kind && r.target == target)
    }

    fn is_slower(&self, project: &str, kind: &str, target: &str) -> bool {
        let found = self.speed_of(project, kind, target);
        found.is_some_and(|r| matches!(r.change, Change::Slower { .. }))
    }

    /// A worktree of the project to run a command in: where it ran last. `None` for the project
    /// in view, whose folder is already right.
    fn folder_of(&self, project: &str) -> Option<PathBuf> {
        if self.cx.facts.here.as_deref() == Some(project) {
            return None;
        }
        let runs = self.c.runs.iter().filter(|r| r.project == project);
        let newest = runs.max_by_key(|r| r.started_ms).map(|r| &r.worktree);
        let days = self.c.targets.iter().filter(|t| t.project == project);
        let newest = newest.or_else(|| days.min_by_key(|t| t.age).map(|t| &t.worktree));
        newest.map(PathBuf::from)
    }
}

/// Every suggestion, the one that saves most first.
pub(super) fn suggestions(week: &Week<'_>) -> Vec<Suggestion> {
    let mut all = reuse::all(week);
    all.extend(slower::all(week));
    all.extend(stored::all(week));
    all.extend(unused::all(week.cx));
    let names = &week.cx.facts.names;
    for s in &mut all {
        if let Some(unit) = &s.unit {
            s.project = Some(names.project(&unit.project));
        }
    }
    // The larger part of a day comes first, then what is saved once, then what has no number.
    let share = |s: &Suggestion| {
        let part = |saved: Option<u64>, whole: u64| match saved {
            Some(saved) if whole > 0 => saved as f64 / whole as f64,
            _ => 0.0,
        };
        let written = week.written.known / u64::from(week.days);
        part(s.saves.time, week.time).max(part(s.saves.bytes, written))
    };
    // One that is fixed or dropped goes after those still open.
    all.sort_by(|a, b| {
        let once = |s: &Suggestion| s.saves.once.unwrap_or(0);
        a.state()
            .closed()
            .cmp(&b.state().closed())
            .then_with(|| share(b).total_cmp(&share(a)))
            .then_with(|| once(b).cmp(&once(a)))
            .then_with(|| a.key.cmp(&b.key))
    });
    all
}

fn not_analysed(cx: &Cx<'_>, speed: &[SpeedRow]) -> Result<Vec<String>, Gap> {
    let stored = &cx.insights()?.projects;
    let has = |id: &str| stored.iter().any(|p: &InsightProject| p.project == id);
    let ran: BTreeSet<&str> = speed.iter().map(|r| r.project.as_str()).collect();
    let without = ran.into_iter().filter(|id| !has(id));
    Ok(without.map(|id| cx.facts.names.project(id)).collect())
}

/// Whole GB from 10 on, because an estimate is no finer.
pub(super) fn about_bytes(bytes: u64) -> u64 {
    const GB: u64 = 1_000_000_000;
    if bytes < 10 * GB {
        bytes
    } else {
        (bytes + GB / 2) / GB * GB
    }
}

/// `9m 50s`: to the nearest second, because the parts of an estimate are no finer.
pub(super) fn about(ms: u64) -> String {
    if ms < 1_000 {
        return fmt::took(ms);
    }
    fmt::took((ms + 500) / 1_000 * 1_000)
}

/// Where a suggestion stands, as its row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    /// Worked out by this page from the week's runs, so it has no history and no status.
    Live,
    NotStarted,
    InProgress,
    Fixed,
    Dropped,
    /// A person called it fixed, and an analysis since found it again.
    NotAddressed,
    /// It stopped with another version of fastgate than the one that last held it.
    Gone,
    /// A word this view does not know, from a newer fastgate.
    Unknown,
}

impl State {
    fn of(word: &str) -> Option<Self> {
        Some(match word {
            "not-started" => Self::NotStarted,
            "in-progress" => Self::InProgress,
            "fixed" => Self::Fixed,
            "dropped" => Self::Dropped,
            "not-addressed" => Self::NotAddressed,
            "gone" => Self::Gone,
            _ => return None,
        })
    }

    /// The words of its cell; `None` for one that has no status.
    pub(super) fn words(self) -> Option<&'static str> {
        match self {
            Self::Live => None,
            Self::NotStarted => Some("not started"),
            Self::InProgress => Some("in progress"),
            Self::Fixed => Some("fixed"),
            Self::Dropped => Some("dropped"),
            Self::NotAddressed => Some("not addressed"),
            Self::Gone => Some("gone"),
            Self::Unknown => Some(crate::fmt::UNKNOWN),
        }
    }

    /// The status `x` sets next, as the program takes it: started, then fixed, then dropped,
    /// then open again.
    pub(super) fn next(self) -> Option<&'static str> {
        match self {
            Self::Live => None,
            Self::NotStarted | Self::NotAddressed | Self::Unknown => Some("in-progress"),
            Self::InProgress => Some("fixed"),
            Self::Fixed | Self::Gone => Some("dropped"),
            Self::Dropped => Some("not-started"),
        }
    }

    /// Fixed, dropped and gone are closed, and their rows come last.
    pub(super) fn closed(self) -> bool {
        matches!(self, Self::Fixed | Self::Dropped | Self::Gone)
    }
}

impl Suggestion {
    pub(super) fn state(&self) -> State {
        let word = self.followed.as_ref().map(|f| f.tracked.status.as_str());
        word.map_or(State::Live, |word| {
            State::of(word).unwrap_or(State::Unknown)
        })
    }
}
