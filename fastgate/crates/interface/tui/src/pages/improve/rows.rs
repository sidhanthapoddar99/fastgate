//! What there is to change, as `fastgate improve` lists it: one row for one target and one cause,
//! made of the finding of `fastgate analyze` and the suggestions that answer it. The build folders
//! that nobody uses stand between them.

use super::entries::{self, Entries, Tag};
use super::state::State;
use super::{told, unused};
use crate::analysis::{Improved, Worth};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::worth::{Shows, Ways};
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Goes, More, Part};
use fastgate_analyze::{Advice, Finding, MissAdvice, NoTime, Suggested, Sure, WriteAdvice};
use fastgate_status::{Insight, InsightProject, Tracked};

/// What a change wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wins {
    /// So many milliseconds of the last 7 days, which can be none.
    Time(u64),
    /// So much room on the disk, once.
    Bytes(u64),
    /// A comparison over seven days, separate from removable folders.
    Comparison(fastgate_analyze::CacheAmount),
    /// What the entry says it costs, when it says so.
    Cost(Option<fastgate_diag::Cost>),
    /// Nothing says how much.
    Unknown(NoTime),
    /// The runs that say it are being read.
    Reading,
    /// They cannot be read.
    Unread,
}

/// A suggestion that the project's own analysis stored, with its history.
#[derive(Clone, Copy)]
pub(super) struct Stored<'a> {
    pub(super) of: &'a InsightProject,
    pub(super) tracked: &'a Tracked,
    /// As the last analysis found it.
    pub(super) found: Option<&'a Insight>,
    pub(super) wins: Wins,
}

/// What `x` moves on.
#[derive(Clone)]
pub(super) struct Followed {
    /// The project's ID, as the store names it.
    pub(super) project: String,
    pub(super) key: String,
    pub(super) state: State,
    /// Why it can never be ignored.
    pub(super) always: Option<&'static str>,
}

impl Followed {
    pub(super) fn of(of: &InsightProject, tracked: &Tracked) -> Self {
        Self {
            project: of.project.clone(),
            key: tracked.key.clone(),
            state: State::of(&tracked.status),
            always: fastgate_diag::level::always_shown(tracked.code()),
        }
    }
}

pub(super) struct Suggestion {
    pub(super) key: String,
    /// What was found, or what to change, with its target first.
    pub(super) title: String,
    /// The same in full, over its details.
    pub(super) name: String,
    /// The project's ID, when it belongs to one.
    pub(super) project: Option<String>,
    /// The target, or the worktree of a folder.
    pub(super) about: String,
    pub(super) wins: Wins,
    pub(super) sure: Option<Sure>,
    /// Somebody still has to follow it.
    pub(super) open: bool,
    /// Where it stands, when it is not at the start.
    pub(super) state: Option<State>,
    /// That it is a warning, or that somebody ignores it.
    pub(super) tag: Option<Tag>,
    /// The list leaves it out at first.
    pub(super) aside: bool,
    /// The way that is chosen, and all of them.
    pub(super) followed: Option<Followed>,
    pub(super) ways: Ways,
    pub(super) facts: Vec<Group>,
    pub(super) parts: Vec<Part>,
    pub(super) more: More,
    pub(super) goes: Goes,
}

impl Suggestion {
    /// Its part of the list: the open warnings, what is open, what is closed, what somebody
    /// ignores, and what the list leaves out at first.
    fn place(&self) -> u8 {
        match self.tag {
            _ if self.aside => 4,
            Some(Tag::Ignored) => 3,
            Some(Tag::Warning) => 0,
            None if self.open => 1,
            None => 2,
        }
    }
}

/// The rows, and how many more the list leaves out at first with the reasons.
pub(super) struct Rows {
    pub(super) all: Vec<Suggestion>,
    pub(super) left_out: Option<(usize, String)>,
}

/// `improved`: what the runs say, or why they do not say it yet.
pub(super) fn rows(cx: &Cx<'_>, improved: Result<&Improved, &Gap>) -> Rows {
    let stored = stored(cx, improved);
    let suggested: Vec<Suggested<'_>> = stored.iter().map(Stored::suggested).collect();
    let none = Vec::new();
    let findings = improved.map_or(&none, |improved| &improved.worth.first);
    let found: Vec<&Finding> = findings.iter().map(|(finding, _)| finding).collect();
    let advice = fastgate_analyze::advice(&found, &suggested);
    let keys = improved.map_or_else(|_| Vec::new(), |improved| keys(&improved.worth));
    let all = cx.scope.worth.all;
    let listed = advice.iter().filter(|one| all || one.aside.is_none());
    let mut rows: Vec<Suggestion> = listed
        .map(|one| {
            let finding = one.finding.map(|at| (&findings[at], keys[at].clone()));
            row(cx, (one, finding), &stored)
        })
        .collect();
    // The room of a folder comes after every time, and before what has none.
    let timed = |s: &Suggestion| s.open && !s.aside && matches!(s.wins, Wins::Time(1..));
    let end = rows.iter().position(|s| !timed(s)).unwrap_or(rows.len());
    let mut entries = Entries::of(cx);
    let compared = improved.map_or_else(|_| Vec::new(), |found| compared(cx, found, &mut entries));
    rows.splice(end..end, compared.into_iter().chain(unused::all(cx)));
    let rest = entries.rest(cx, improved.is_ok());
    let over = rest.iter().filter(|s| s.aside).count();
    rows.extend(rest.into_iter().filter(|s| all || !s.aside));
    rows.retain(|s| entries::shown(cx.scope.worth.shows, s.tag));
    rows.sort_by_key(Suggestion::place);
    let left_out = left_out(fastgate_analyze::left_out(&advice), over);
    let left_out = left_out.filter(|_| cx.scope.worth.shows == Shows::All);
    if let Some((many, why)) = &left_out {
        let end = rows.iter().position(|s| s.aside).unwrap_or(rows.len());
        rows.insert(end, line(cx, *many, why));
    }
    Rows {
        all: rows,
        left_out,
    }
}

/// What the recorded runs show of builds and reused passes, each with where its entry stands.
fn compared(cx: &Cx<'_>, found: &Improved, entries: &mut Entries<'_>) -> Vec<Suggestion> {
    let writes = WriteAdvice::briefs(&found.writes).into_iter();
    let writes = writes.map(|(row, brief)| (super::writes::one(cx, row, brief), row.key()));
    let builds = found.rebuilds.iter();
    let builds = builds.map(|row| (super::writes::programs(cx, row), row.key()));
    let misses = MissAdvice::briefs(&found.misses).into_iter();
    let misses = misses.map(|(row, brief)| (super::writes::miss(cx, row, brief), row.key()));
    let ram = found.ram.iter();
    let ram = ram.map(|row| (super::writes::ram(cx, row), row.key()));
    let all = writes.chain(builds).chain(misses).chain(ram);
    all.map(|(row, key)| entries.answered(cx, row, &key))
        .collect()
}

/// What the list leaves out with the `over` entries that the last run did not give any more.
fn left_out(known: Option<(usize, String)>, over: usize) -> Option<(usize, String)> {
    let words = format!("{over} that the last run did not give any more");
    match (known, over) {
        (known, 0) => known,
        (None, _) => Some((over, words)),
        (Some((many, why)), _) => Some((many + over, format!("{why} and {words}"))),
    }
}

/// The key of each finding's row, in their order. Two causes of one target are two findings.
pub(in crate::pages) fn keys(worth: &Worth) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for (finding, _) in &worth.first {
        let about = (finding.kind.as_deref(), finding.target.as_deref());
        let key = key_of(&format!("{:?}", finding.rule), &finding.project, about);
        let nth = (1..).map(|nth| match nth {
            1 => key.clone(),
            nth => format!("{key}#{nth}"),
        });
        keys.extend(nth.into_iter().find(|key| !keys.contains(key)));
    }
    keys
}

fn key_of(cause: &str, project: &str, (kind, target): (Option<&str>, Option<&str>)) -> String {
    let (kind, target) = (kind.unwrap_or_default(), target.unwrap_or_default());
    format!("improve:{cause}:{project}:{kind}:{target}")
}

/// Every suggestion of an analysis that `fastgate improve` follows, also those that are closed.
fn stored<'a>(cx: &Cx<'a>, improved: Result<&Improved, &Gap>) -> Vec<Stored<'a>> {
    let Ok(stored) = cx.insights() else {
        return Vec::new();
    };
    let shown = stored.projects.iter().filter(|p| cx.shows(&p.project));
    let each = shown.flat_map(|of| of.tracked.iter().map(move |tracked| (of, tracked)));
    let each = each.filter(|(_, tracked)| !entries::alone(tracked));
    let one = |(of, tracked): (&'a InsightProject, &'a Tracked)| Stored {
        of,
        tracked,
        found: of.suggestions.iter().find(|s| s.key() == tracked.key),
        wins: match improved {
            _ if tracked.closed() => Wins::Unknown(NoTime::Closed),
            Err(Gap::Reading) => Wins::Reading,
            Err(_) => Wins::Unread,
            Ok(improved) => {
                let known = improved
                    .wins
                    .get(&(of.project.clone(), tracked.key.clone()));
                match known.copied().unwrap_or(Err(NoTime::Unknown)) {
                    Ok(ms) => Wins::Time(ms),
                    // It was closed when the runs were read, and they are read again.
                    Err(NoTime::Closed) => Wins::Reading,
                    Err(why) => Wins::Unknown(why),
                }
            }
        },
    };
    each.map(one).collect()
}

impl Stored<'_> {
    fn suggested(&self) -> Suggested<'_> {
        Suggested {
            project: &self.of.project,
            key: &self.tracked.key,
            open: !self.tracked.closed(),
            marked: self.tracked.marked(),
            found: self.found.is_some(),
            wins: match self.wins {
                Wins::Time(ms) => Some(Ok(ms)),
                Wins::Unknown(why) => Some(Err(why)),
                Wins::Bytes(_)
                | Wins::Comparison(_)
                | Wins::Cost(_)
                | Wins::Reading
                | Wins::Unread => None,
            },
        }
    }

    pub(super) fn state(&self) -> State {
        State::of(&self.tracked.status)
    }
}

type Found<'a> = (&'a (Finding, Vec<String>), String);

fn row(
    cx: &Cx<'_>,
    (one, finding): (&Advice, Option<Found<'_>>),
    stored: &[Stored<'_>],
) -> Suggestion {
    let about = (one.kind.as_deref(), one.target.as_deref());
    let counted = one.ways.iter();
    let others = (one.others.iter()).filter(|_| cx.scope.worth.all || one.aside.is_some());
    let mut ways: Vec<&Stored<'_>> = counted.chain(others).map(|at| &stored[*at]).collect();
    // The one that a person works on is the first, and then the one that wins the most.
    ways.sort_by_key(|way| way.tracked.closed() || !way.tracked.marked());
    let key = match (&finding, one.cause, ways.first()) {
        (Some((_, key)), ..) => key.clone(),
        (None, Some(cause), _) => key_of(&format!("{cause:?}"), &one.project, about),
        (None, None, way) => {
            let of = way.map_or("", |way| way.tracked.key.as_str());
            format!("improve:{}:{of}", one.project)
        }
    };
    let keys = || ways.iter().map(|way| way.tracked.key.as_str());
    let chosen = cx.scope.worth.chosen(&one.project, keys());
    let chosen = chosen.unwrap_or(0);
    let way = ways.get(chosen).copied();
    let details = told::details(
        cx,
        one,
        finding.map(|(finding, _)| finding),
        (&ways, chosen),
    );
    let states = ways.iter().map(|way| way.state());
    Suggestion {
        key,
        title: one.title.clone(),
        name: details.name,
        project: Some(one.project.clone()),
        about: one.target.clone().unwrap_or_default(),
        wins: match (one.wins, way) {
            (Some(Ok(ms)), _) => Wins::Time(ms),
            (Some(Err(why)), _) => Wins::Unknown(why),
            (None, way) => way.map_or(Wins::Reading, |way| way.wins),
        },
        sure: one.sure,
        open: one.open,
        state: (states.min_by_key(|state| state.rank())).filter(|s| *s != State::NotStarted),
        tag: None,
        aside: one.aside.is_some(),
        followed: way.map(|way| Followed::of(way.of, way.tracked)),
        ways: Ways {
            project: one.project.clone(),
            keys: keys().map(str::to_owned).collect(),
            chosen,
        },
        facts: details.facts,
        parts: details.parts,
        more: details.more,
        goes: match about {
            (Some(kind), Some(target)) => Goes::Target {
                project: one.project.clone(),
                kind: kind.to_owned(),
                target: target.to_owned(),
            },
            _ => Goes::Nowhere,
        },
    }
}

/// The last line of the list, which says how many are left out. The rows behind it are those, once
/// a person asked for them.
fn line(cx: &Cx<'_>, many: usize, why: &str) -> Suggestion {
    let n = fmt::number(many as u64);
    let them = if many == 1 { "it" } else { "them" };
    let (title, does) = match cx.scope.worth.all {
        true => (
            format!("{n} left out at first. l hides {them}"),
            format!("hides {them} again"),
        ),
        false => (
            format!("{n} more left out. l shows {them}"),
            format!("shows {them}"),
        ),
    };
    Suggestion {
        key: LEFT_OUT.to_owned(),
        name: "What the list leaves out at first".to_owned(),
        title,
        project: None,
        about: String::new(),
        wins: Wins::Unknown(NoTime::Unknown),
        sure: None,
        open: false,
        state: None,
        tag: None,
        aside: false,
        followed: None,
        ways: Ways::default(),
        facts: vec![
            vec![Fact::new("Left out", why)],
            vec![Fact::new("l or Enter", does)],
        ],
        parts: Vec::new(),
        more: More::command(&["fastgate", "improve", "--all"].map(str::to_owned), None),
        goes: Goes::LeftOut,
    }
}

/// The key of the line that says how many are left out.
pub(crate) const LEFT_OUT: &str = "improve:left-out";
