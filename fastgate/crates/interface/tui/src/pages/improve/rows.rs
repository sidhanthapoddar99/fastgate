//! What there is to change: the findings of `fastgate analyze`, the suggestions that `fastgate
//! improve` follows with the time that each can win, and the build folders that nobody uses.

use super::state::State;
use super::{reuse, unused};
use crate::analysis::{Improved, Worth};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Goes, More};
use fastgate_analyze::{Finding, NoTime, Rule, Sure};
use fastgate_status::{Insight, InsightProject, ShownBy, Tracked};
use std::cmp::Reverse;
use std::path::PathBuf;

/// What a change wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wins {
    /// So many milliseconds of the last 7 days, which can be none.
    Time(u64),
    /// So much room on the disk, once.
    Bytes(u64),
    /// Nothing says how much.
    Unknown(NoTime),
    /// The runs that say it are being read.
    Reading,
}

/// A stored suggestion's history, which `x` moves on.
#[derive(Clone)]
pub(super) struct Followed {
    /// The project's ID, as the store names it.
    pub(super) project: String,
    pub(super) tracked: Tracked,
}

pub(super) struct Suggestion {
    pub(super) key: String,
    /// What to change, or what was found.
    pub(super) change: String,
    /// The project's ID, when it belongs to one.
    pub(super) project: Option<String>,
    /// The target, or the worktree of a folder.
    pub(super) about: String,
    pub(super) wins: Wins,
    pub(super) sure: Option<Sure>,
    /// Its history and status, for a suggestion the project's own analysis stored.
    pub(super) followed: Option<Followed>,
    pub(super) facts: Vec<Group>,
    pub(super) more: More,
    pub(super) goes: Goes,
}

impl Suggestion {
    /// `None` for one that is worked out from the runs each time.
    pub(super) fn state(&self) -> Option<State> {
        let followed = self.followed.as_ref()?;
        Some(State::of(&followed.tracked.status))
    }

    pub(super) fn closed(&self) -> bool {
        self.state().is_some_and(State::closed)
    }

    /// The most time first, then the most room, then what has no number, then what wins nothing. The
    /// closed ones are last, and a finding stands before the suggestions that share its time.
    fn order(&self) -> (bool, u8, Reverse<u64>, bool) {
        let (class, much) = match self.wins {
            Wins::Time(0) => (3, 0),
            Wins::Time(ms) => (0, ms),
            Wins::Bytes(bytes) => (1, bytes),
            Wins::Unknown(_) | Wins::Reading => (2, 0),
        };
        (self.closed(), class, Reverse(much), self.followed.is_some())
    }
}

/// `improved`: what the runs say. `None` until they are read.
pub(super) fn all(cx: &Cx<'_>, improved: Option<&Improved>) -> Vec<Suggestion> {
    let mut all = improved.map_or_else(Vec::new, |found| findings(cx, &found.worth));
    all.extend(stored(cx, improved));
    all.extend(unused::all(cx));
    all.sort_by_cached_key(|s| (s.order(), s.key.clone()));
    all
}

/// The key of each finding's row, in their order. Two causes of one target are two findings.
pub(in crate::pages) fn keys(worth: &Worth) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for (finding, _) in &worth.first {
        let (kind, target) = (finding.kind.as_deref(), finding.target.as_deref());
        let key = format!(
            "improve:{:?}:{}:{}:{}",
            finding.rule,
            finding.project,
            kind.unwrap_or_default(),
            target.unwrap_or_default()
        );
        let nth = (1..).map(|nth| match nth {
            1 => key.clone(),
            nth => format!("{key}#{nth}"),
        });
        keys.extend(nth.into_iter().find(|key| !keys.contains(key)));
    }
    keys
}

fn findings(cx: &Cx<'_>, worth: &Worth) -> Vec<Suggestion> {
    let one = |((finding, next), key): (&(Finding, Vec<String>), String)| Suggestion {
        key,
        change: finding.message.clone(),
        project: Some(finding.project.clone()),
        about: finding.target.clone().unwrap_or_default(),
        wins: Wins::Time(finding.time_ms),
        sure: Some(finding.sure),
        followed: None,
        facts: facts(cx, finding),
        more: more(cx, finding, next),
        goes: match (&finding.kind, &finding.target) {
            (Some(kind), Some(target)) => Goes::Target {
                project: finding.project.clone(),
                kind: kind.clone(),
                target: target.clone(),
            },
            _ => Goes::Nowhere,
        },
    };
    worth.first.iter().zip(keys(worth)).map(one).collect()
}

/// What is known of a finding, in the words of the analyzer.
pub(in crate::pages) fn facts(cx: &Cx<'_>, finding: &Finding) -> Vec<Group> {
    let what = [
        Some(Fact::new(
            "Project",
            cx.facts.names.project(&finding.project),
        )),
        Fact::maybe("Target", finding.target.as_ref()),
        Fact::maybe("Kind", finding.kind.as_ref()),
    ];
    let twice = (finding.counted_before_ms > 0).then(|| {
        let before = fmt::took(finding.counted_before_ms);
        format!("up to {before} of it can be in the findings before it too")
    });
    let time = [
        Some(Fact::new("Time", fmt::took(finding.time_ms))),
        Some(Fact::new("How sure", finding.sure.word())),
        Some(Fact::new("Runs", fmt::number(finding.runs as u64))),
        Fact::maybe("Counted twice", twice),
    ];
    let why = vec![
        Fact::new("Evidence", crate::say::first_up(&finding.evidence)),
        Fact::new("Meaning", crate::say::first_up(&finding.why)),
    ];
    let mut facts = vec![
        what.into_iter().flatten().collect(),
        time.into_iter().flatten().collect(),
        why,
    ];
    if let (Rule::NeverReused, Some(target)) = (finding.rule, &finding.target) {
        facts.extend(reuse::way(cx, &finding.project, target));
    }
    facts
}

/// The command that shows more of a finding.
pub(in crate::pages) fn more(cx: &Cx<'_>, finding: &Finding, next: &[String]) -> More {
    More::command(next, folder_of(cx, &finding.project))
}

/// A worktree of the project to run a command in: where it ran last. `None` for the project in
/// view, whose folder is already right.
fn folder_of(cx: &Cx<'_>, project: &str) -> Option<PathBuf> {
    if cx.facts.here.as_deref() == Some(project) {
        return None;
    }
    let runs = cx.runs().iter().filter(|run| run.project == project);
    let newest = runs.max_by_key(|run| run.started_ms);
    let targets = cx.commands().map_or(&[][..], |c| &c.targets);
    let days = targets.iter().filter(|day| day.project == project);
    let newest = newest.map(|run| &run.worktree);
    let newest = newest.or_else(|| days.min_by_key(|day| day.age).map(|day| &day.worktree));
    newest.map(PathBuf::from)
}

/// The suggestions that `fastgate improve` follows, but for the closed ones that no analysis finds
/// any more.
fn stored(cx: &Cx<'_>, improved: Option<&Improved>) -> Vec<Suggestion> {
    let Ok(stored) = cx.insights() else {
        return Vec::new();
    };
    let shown = stored.projects.iter().filter(|p| cx.shows(&p.project));
    let each = shown.flat_map(|p| {
        let kept = p.tracked.iter().filter_map(move |tracked| {
            let found = p.suggestions.iter().find(|s| s.key() == tracked.key);
            let open = !State::of(&tracked.status).closed();
            (open || found.is_some()).then_some((p, tracked, found))
        });
        kept.map(|(p, tracked, found)| one(cx, p, (tracked, found), improved))
    });
    each.collect()
}

/// How many closed ones the page leaves out.
pub(super) fn left_out(cx: &Cx<'_>) -> usize {
    let stored = cx.insights().map_or(&[][..], |stored| &stored.projects);
    let shown = stored.iter().filter(|p| cx.shows(&p.project));
    let gone = shown.flat_map(|p| {
        p.tracked.iter().filter(move |tracked| {
            State::of(&tracked.status).closed()
                && !p.suggestions.iter().any(|s| s.key() == tracked.key)
        })
    });
    gone.count()
}

fn one(
    cx: &Cx<'_>,
    p: &InsightProject,
    (tracked, found): (&Tracked, Option<&Insight>),
    improved: Option<&Improved>,
) -> Suggestion {
    let (kind, target, case) = tracked.about().unwrap_or_default();
    let state = State::of(&tracked.status);
    let wins = match improved {
        _ if state.closed() => Wins::Unknown(NoTime::Closed),
        None => Wins::Reading,
        Some(improved) => {
            let known = improved.wins.get(&(p.project.clone(), tracked.key.clone()));
            match known.copied().unwrap_or(Err(NoTime::Unknown)) {
                Ok(ms) => Wins::Time(ms),
                Err(why) => Wins::Unknown(why),
            }
        }
    };
    let (change, rest) = match found {
        Some(found) => found
            .message
            .split_once(". ")
            .unwrap_or((&found.message, "")),
        // As the command shows one that the last analysis did not find.
        None => (tracked.key.as_str(), ""),
    };
    let next = found.map(|found| found.next.clone());
    let next = next.filter(|next| !next.is_empty());
    let next = next.unwrap_or_else(|| ["fastgate", "improve"].map(str::to_owned).to_vec());
    let what = [
        Some(Fact::new("Project", cx.facts.names.project(&p.project))),
        Some(Fact::new("Target", target)),
        Some(Fact::new("Kind", kind)),
        Fact::maybe("Part", case),
    ];
    let time = vec![time(wins), Fact::new("How sure", Sure::AtMost.word())];
    Suggestion {
        key: format!("improve:{}:{}", p.project, tracked.key),
        change: change.trim_end_matches('.').to_owned(),
        project: Some(p.project.clone()),
        about: target.to_owned(),
        wins,
        sure: matches!(wins, Wins::Time(_)).then_some(Sure::AtMost),
        followed: Some(Followed {
            project: p.project.clone(),
            tracked: tracked.clone(),
        }),
        facts: vec![
            what.into_iter().flatten().collect(),
            match wins {
                Wins::Time(_) => time,
                _ => time.into_iter().take(1).collect(),
            },
            Fact::maybe("Evidence", Some(rest).filter(|rest| !rest.is_empty()))
                .into_iter()
                .collect(),
            history(cx, tracked, state),
        ],
        more: More::command(&next, folder_of(cx, &p.project)),
        goes: Goes::Target {
            project: p.project.clone(),
            kind: kind.to_owned(),
            target: target.to_owned(),
        },
    }
}

/// What it can win, or why nothing says so.
fn time(wins: Wins) -> Fact {
    let says = match wins {
        Wins::Time(0) => "nothing: no run of the last 7 days waited for its target alone".into(),
        Wins::Time(ms) => fmt::took(ms),
        Wins::Bytes(bytes) => fmt::disk(bytes),
        Wins::Reading => "being read".into(),
        Wins::Unknown(NoTime::Closed) => "none, because it is closed".into(),
        Wins::Unknown(NoTime::Older) => {
            "older: its target got slower before the last 7 days".into()
        }
        Wins::Unknown(NoTime::Unknown) => "unknown: the kept runs do not say it".into(),
    };
    Fact::new("Time", says)
}

/// Its status with the key that moves it, and the runs that first and last held it.
fn history(cx: &Cx<'_>, tracked: &Tracked, state: State) -> Group {
    let by = |by: Option<&ShownBy>| match by {
        Some(by) => {
            let run = by.short_id.as_deref().unwrap_or("no longer kept");
            format!("{run}, by fastgate {}", by.fastgate)
        }
        None => fmt::UNKNOWN.to_owned(),
    };
    let since = i64::try_from(tracked.first_ms).map(|ms| cx.facts.time.short(ms));
    let since = since.map_or_else(|_| String::new(), |since| format!(" since {since}"));
    let mine = cx.doc.fastgate.as_str();
    let other = tracked.last.as_ref().is_some_and(|by| by.fastgate != mine);
    let version = tracked.last.as_ref();
    let version = version.map(|by| format!("fastgate {}", by.fastgate));
    let looks = (other && !state.closed())
        .then(|| format!("{mine} has not looked yet. It does when the next run there ends."));
    [
        Some(Fact::new("Status", format!("{}. x sets it", state.words())).colour(state.role())),
        Some(Fact::new("Its ID", &tracked.id)),
        Some(Fact::new(
            "Seen",
            format!("{} times{since}", fmt::number(tracked.seen)),
        )),
        Some(Fact::new("First run", by(tracked.first.as_ref()))),
        Some(
            match tracked.last.as_ref().and_then(|by| by.short_id.as_ref()) {
                Some(id) => Fact::id("Last run", id),
                None => Fact::new("Last run", "no longer kept"),
            },
        ),
        Fact::maybe("Found by", version),
        Fact::maybe("Installed", looks),
    ]
    .into_iter()
    .flatten()
    .collect()
}
