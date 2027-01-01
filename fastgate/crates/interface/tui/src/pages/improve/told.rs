//! What the details say of a row: what its finding counts, and each way to change it with its state
//! and its command.

use super::reuse;
use super::rows::{Stored, Wins};
use super::state::State;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{More, Part};
use crate::say::first_up;
use fastgate_analyze::{Advice, Finding, NoTime, Rule, Sure, to_do};
use fastgate_status::{ShownBy, Tracked};
use std::path::PathBuf;

pub(super) struct Details {
    pub(super) name: String,
    pub(super) facts: Vec<Group>,
    pub(super) parts: Vec<Part>,
    pub(super) more: More,
}

/// `chosen`: the way that `x` moves on and whose command `c` copies.
pub(super) fn details(
    cx: &Cx<'_>,
    one: &Advice,
    finding: Option<&(Finding, Vec<String>)>,
    (ways, chosen): (&[&Stored<'_>], usize),
) -> Details {
    let left_out = left_out(cx, one);
    let command = |way: &Stored<'_>| next(cx, way);
    match (finding, ways) {
        (Some((finding, next)), []) => {
            let mut facts = facts(cx, finding);
            facts.push(left_out);
            Details {
                name: finding.message.clone(),
                facts,
                parts: Vec::new(),
                more: more(cx, finding, next),
            }
        }
        (None, [way]) => {
            let mut facts = vec![about(cx, one, Some(way))];
            facts.extend(way_facts(cx, way, true));
            facts.push(left_out);
            Details {
                name: name(way),
                facts,
                parts: Vec::new(),
                more: command(way),
            }
        }
        _ => {
            let (name, mut facts) = match finding {
                Some((finding, next)) => {
                    let mut facts = facts(cx, finding);
                    let more = more(cx, finding, next);
                    facts.push(vec![Fact::command("See more", more.text, false)]);
                    (finding.message.clone(), facts)
                }
                None => (one.title.clone(), vec![about(cx, one, None)]),
            };
            facts.push(left_out);
            let places = (0..ways.len()).map(|by| (chosen + by) % ways.len());
            let part = |at: usize| {
                let (way, is_chosen) = (ways[at], at == chosen);
                let mut facts = way_facts(cx, way, is_chosen);
                let copied = Fact::command("Command", command(way).text, is_chosen);
                facts.push(vec![copied]);
                Part {
                    title: match ways.len() {
                        1 => "What to do".to_owned(),
                        all => format!("Way {} of {all}", at + 1),
                    },
                    name: self::name(way),
                    facts,
                }
            };
            Details {
                name,
                facts,
                parts: places.map(part).collect(),
                more: ways
                    .get(chosen)
                    .map_or_else(|| More::command(&[], None), |way| command(way)),
            }
        }
    }
}

/// What the suggestion says first, or its few words when the last analysis did not find it.
fn name(way: &Stored<'_>) -> String {
    let said = way.found.map(|found| sentences(&found.message).0);
    said.map_or_else(|| first_up(&to_do(&way.tracked.key)), str::to_owned)
}

/// The first sentence, and the rest.
pub(super) fn sentences(message: &str) -> (&str, &str) {
    let (first, rest) = message.split_once(". ").unwrap_or((message, ""));
    (first.trim_end_matches('.'), rest)
}

/// The project of a row, unless the page is in one project, whose title names it.
pub(super) fn project(cx: &Cx<'_>, id: Option<&str>) -> Option<Fact> {
    let id = id.filter(|_| cx.scope.project().is_none())?;
    Some(Fact::new("Project", cx.facts.names.project(id)))
}

fn about(cx: &Cx<'_>, one: &Advice, way: Option<&Stored<'_>>) -> Group {
    let part = way.and_then(|way| way.tracked.about()?.2);
    let facts = [
        project(cx, Some(&one.project)),
        Fact::maybe("Check", one.target.as_ref()),
        Fact::maybe("Kind", one.kind.as_ref()),
        Fact::maybe("Part", part),
    ];
    facts.into_iter().flatten().collect()
}

/// How many more suggestions there are about it that the list leaves out.
fn left_out(cx: &Cx<'_>, one: &Advice) -> Group {
    if cx.scope.worth.all || one.aside.is_some() || one.others.is_empty() {
        return Vec::new();
    }
    let more = fmt::count(one.others.len() as u64, "suggestion", "suggestions");
    vec![Fact::new(
        "Left out",
        format!("{more} more about it, not found any more or with no measured gain. l shows them"),
    )]
}

/// What is known of a finding, in the words of the analyzer.
pub(in crate::pages) fn facts(cx: &Cx<'_>, finding: &Finding) -> Vec<Group> {
    let what = [
        project(cx, Some(&finding.project)),
        Fact::maybe("Check", finding.target.as_ref()),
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
        Fact::new("Evidence", first_up(&finding.evidence)),
        Fact::new("Meaning", first_up(&finding.why)),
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

/// The command that shows more of a suggestion.
fn next(cx: &Cx<'_>, way: &Stored<'_>) -> More {
    let next = way.found.map(|found| found.next.clone());
    let next = next.filter(|next| !next.is_empty());
    let next = next.unwrap_or_else(|| ["fastgate", "improve", "--all"].map(str::to_owned).to_vec());
    More::command(&next, folder_of(cx, &way.of.project))
}

/// A worktree of the project to run a command in: where it ran last. `None` for the project in
/// view, whose folder is already right.
pub(super) fn folder_of(cx: &Cx<'_>, project: &str) -> Option<PathBuf> {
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

/// What a way wins, why, and its history.
fn way_facts(cx: &Cx<'_>, way: &Stored<'_>, is_chosen: bool) -> Vec<Group> {
    let mut wins = vec![time(way.wins)];
    if matches!(way.wins, Wins::Time(_)) {
        wins.push(Fact::new("How sure", Sure::AtMost.word()));
    }
    let evidence = way.found.map(|found| sentences(&found.message).1);
    let evidence = Fact::maybe("Evidence", evidence.filter(|rest| !rest.is_empty()));
    let gone = way.found.is_none();
    let gone = gone.then(|| Fact::new("Last gate", "did not find it any more"));
    vec![
        wins,
        evidence.into_iter().chain(gone).collect(),
        history(cx, way.tracked, is_chosen),
    ]
}

/// What it can win, or why nothing says so.
fn time(wins: Wins) -> Fact {
    let says = match wins {
        Wins::Time(0) => "nothing: no run of the last 7 days waited for its check alone".into(),
        Wins::Time(ms) => fmt::took(ms),
        Wins::Bytes(bytes) => fmt::disk(bytes),
        Wins::Comparison(amount) => amount.label(),
        Wins::Cost(cost) => cost.map_or_else(|| fmt::UNKNOWN.into(), fastgate_base::format::cost),
        Wins::Reading => "being read".into(),
        Wins::Unread => "not known: the runs could not be read".into(),
        Wins::Unknown(NoTime::Closed) => "none, because it is closed".into(),
        Wins::Unknown(NoTime::Unknown) => "unknown: the kept runs do not say it".into(),
    };
    Fact::new("Time", says)
}

/// Its status with the key that moves it, and the runs that first and last held it.
pub(super) fn history(cx: &Cx<'_>, tracked: &Tracked, is_chosen: bool) -> Group {
    let state = State::of(&tracked.status);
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
    let status = match is_chosen {
        true => format!("{}. x sets it", state.words()),
        false => state.words().to_owned(),
    };
    let last = tracked.last.as_ref().and_then(|by| by.short_id.as_ref());
    [
        Some(Fact::new("Status", status).colour(state.role())),
        Some(Fact::new("Its ID", &tracked.id)),
        Some(Fact::new(
            "Seen",
            format!("{} times{since}", fmt::number(tracked.seen)),
        )),
        Some(Fact::new("First run", by(tracked.first.as_ref()))),
        Some(match last {
            // The button and `i` are for the way that is chosen.
            Some(id) if is_chosen => Fact::id("Last run", id),
            Some(id) => Fact::new("Last run", id),
            None => Fact::new("Last run", "no longer kept"),
        }),
        Fact::maybe("Found by", version),
        Fact::maybe("Installed", looks),
    ]
    .into_iter()
    .flatten()
    .collect()
}
