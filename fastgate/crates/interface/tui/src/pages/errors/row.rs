//! One row of the page, worked out when a document comes: a cause, or one broken file that
//! stops several targets.

use crate::copy::same_worktree;
use crate::cx::Cx;
use crate::model::causes::{CauseRow, order, state};
use crate::model::time::DAY_MS;
use crate::pages::{Item, RowKey, Val};
use crate::say;
use fastgate_status::outcome;
use fastgate_status::{CausePlace, CauseState, Commands, FailureCause};
use std::path::Path;

pub(super) struct Row {
    pub(super) cause: CauseRow,
    /// First met today, and fastgate counted before today, so it knows.
    pub(super) fresh: bool,
    /// The worktrees: first those where it still fails, and in each state the one met last.
    pub(super) places: Vec<Place>,
}

/// How a cause stands in one worktree.
pub(super) struct Place {
    pub(super) at: CausePlace,
    pub(super) stands: Stands,
    /// When a run of only some of its tests passed here since, while it still counts as failing:
    /// the document does not say whether they were the ones that failed.
    pub(super) some_passed: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stands {
    Fails,
    Passes,
    Gone,
}

impl Stands {
    fn of(place: &CausePlace) -> Self {
        match place.passed_ms {
            _ if place.gone => Self::Gone,
            Some(at) if at > place.last_ms => Self::Passes,
            _ => Self::Fails,
        }
    }
}

impl Row {
    /// Whether it needs a person now, whatever range they look at.
    pub(super) fn is_now(&self) -> bool {
        matches!(self.cause.now(), CauseState::Failing | CauseState::NotRun)
    }

    pub(super) fn project(&self, cx: &Cx<'_>) -> String {
        cx.facts.names.project(&self.cause.newest().project)
    }

    /// `api`, `api and 3 more`.
    pub(super) fn target(&self) -> String {
        self.targets().swap_remove(0)
    }

    /// Where it lies, shorter and shorter, the target's name always first: `api and 3 more`,
    /// `api +3`, `api`.
    pub(super) fn targets(&self) -> Vec<String> {
        let first = &self.cause.newest().target;
        match self.cause.parts.len().saturating_sub(1) {
            0 => vec![first.clone()],
            more => vec![
                format!("{first} and {more} more"),
                format!("{first} +{more}"),
                first.clone(),
            ],
        }
    }
}

pub(super) fn row(cx: &Cx<'_>, c: &Commands, cause: CauseRow) -> Row {
    Row {
        fresh: fresh(cx, c, cause.earliest().first_ms),
        places: places(c, &cause.parts),
        cause,
    }
}

/// Whether today is the first time. In the first day of counting everything would be, so
/// nothing is.
fn fresh(cx: &Cx<'_>, c: &Commands, first_ms: i64) -> bool {
    let counted = c
        .oldest_ms
        .is_some_and(|oldest| first_ms - oldest >= DAY_MS);
    counted && cx.facts.time.age(first_ms) == Some(0)
}

/// Each worktree once. Where several targets met the cause, the one that still fails speaks.
fn places(c: &Commands, parts: &[FailureCause]) -> Vec<Place> {
    let mut places: Vec<Place> = Vec::new();
    let all = parts
        .iter()
        .flat_map(|p| p.places.iter().map(move |at| (p, at)));
    for (part, at) in all {
        let stands = Stands::of(at);
        let fails = stands == Stands::Fails;
        let place = Place {
            at: at.clone(),
            stands,
            some_passed: fails.then(|| some_passed(c, part, at)).flatten(),
        };
        let known = places.iter_mut().find(|p| p.at.worktree == at.worktree);
        match known {
            Some(known) if stands < known.stands => *known = place,
            Some(_) => {}
            None => places.push(place),
        }
    }
    places.sort_by_key(|p| (p.stands, std::cmp::Reverse(p.at.last_ms)));
    places
}

/// The newest run of only some tests in which the target passed here after its last failure.
fn some_passed(c: &Commands, part: &FailureCause, place: &CausePlace) -> Option<i64> {
    let since = c.runs.iter().take_while(|r| r.started_ms > place.last_ms);
    let mut passed = since.filter(|r| {
        r.filter.is_some()
            && r.project == part.project
            && r.worktree == place.worktree
            && (r.targets.iter()).any(|t| t.target == part.target && t.status == outcome::PASSED)
    });
    passed.next().map(|r| r.started_ms)
}

/// What find and sort need. Find also looks in what only the detail shows: every line of the
/// cause, its tests and its worktrees.
pub(super) fn item(cx: &Cx<'_>, row: &Row) -> Item {
    let (cause, project) = (&row.cause, row.project(cx));
    let (first, last) = (cause.earliest(), cause.newest());
    let headline = say::cause::line(&last.cause);
    let mut find = vec![state(cause.now()).1, &project];
    find.extend(cause.targets());
    find.extend(headline.as_deref());
    find.extend(row.fresh.then_some("new"));
    find.extend(first.first_commit.as_deref());
    let names = row.places.iter();
    let names: Vec<String> = names
        .map(|p| cx.facts.names.worktree(&p.at.worktree))
        .collect();
    find.extend(names.iter().map(String::as_str));
    for Place { at, .. } in &row.places {
        find.extend(at.passed_commit.as_deref());
        find.extend(same_worktree(Path::new(&at.worktree), &cx.doc.folder).then_some("here"));
    }
    for part in &cause.parts {
        find.extend(part.location.as_deref());
        find.extend(part.cause.iter().chain(&part.cases).map(String::as_str));
    }
    let time = |ms: i64| u64::try_from(ms).map_or(Val::Missing, Val::Num);
    Item {
        key: RowKey(format!("cause:{}\u{1f}{}", first.project, first.key)),
        group: 0,
        find: find.join(" ").to_lowercase(),
        vals: vec![
            Val::Num(u64::from(order(cause.now()))),
            time(first.first_ms),
            Val::Text(format!("{project} {}", row.target())),
            Val::Num(u64::from(cause.runs().0)),
            time(last.last_ms),
        ],
    }
}
