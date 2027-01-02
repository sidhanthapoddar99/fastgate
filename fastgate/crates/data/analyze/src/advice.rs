//! What to change, as one list. One target and one cause are one entry, made of the finding that
//! says what they cost and of the suggestions that say what can be done about them.
//!
//! The list leaves out what nobody can act on now: a suggestion that the newest analysis no longer
//! finds, and one without a time that it can win.

use crate::findings::About;
use crate::{Finding, NoTime, Rule, Sure};
use fastgate_analytics::insights::{self, Wins, track, wins};
use serde::Serialize;
use std::cmp::Reverse;

/// A suggestion that fastgate follows in a project.
#[derive(Debug, Clone, Copy)]
pub struct Suggested<'a> {
    pub project: &'a str,
    /// What names it across analyses.
    pub key: &'a str,
    /// Somebody still has to follow it.
    pub open: bool,
    /// A person set where it stands, so it stays where that person set it.
    pub marked: bool,
    /// The newest analysis of the project found it.
    pub found: bool,
    /// How many milliseconds it can win. `None` while the runs that say it are not read.
    pub wins: Option<Result<u64, NoTime>>,
}

/// Why the list leaves something out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Aside {
    /// The newest analysis does not find it any more.
    NotFound,
    /// The kept runs measure no time that it can win.
    NoGain,
}

/// One thing to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub project: String,
    /// The target it is about and its kind, as a [`Finding`] has them.
    pub target: Option<String>,
    pub kind: Option<String>,
    /// What costs the time. `None` for a suggestion whose cause no rule of the findings has.
    pub cause: Option<Rule>,
    /// What was found, or what to do, in a few words with the target first.
    pub title: String,
    /// The most that one change here wins, in milliseconds. `None` while the runs that say it are
    /// not read.
    pub wins: Option<Result<u64, NoTime>>,
    /// How sure that time is, when there is one.
    pub sure: Option<Sure>,
    /// Somebody still has to follow it.
    pub open: bool,
    /// Why the list leaves it out. `None`: it is in the list.
    pub aside: Option<Aside>,
    /// The place of its finding among those that were given.
    pub finding: Option<usize>,
    /// What can be done about it, as places among the suggestions that were given, the one that
    /// wins the most first.
    pub ways: Vec<usize>,
    /// The suggestions of the same target and cause that the list leaves out.
    pub others: Vec<usize>,
}

impl Suggested<'_> {
    fn aside(&self) -> Option<Aside> {
        match self.wins {
            _ if !self.found => Some(Aside::NotFound),
            None | Some(Ok(1..)) => None,
            _ if self.marked => None,
            Some(_) => Some(Aside::NoGain),
        }
    }

    /// The open one that wins the most comes first.
    fn rank(&self) -> impl Ord + use<> {
        let time = self.wins.and_then(Result::ok);
        (!self.open, Reverse(time), self.key.to_owned())
    }
}

/// What the suggestion with this key asks for, in words that stand behind the name of its target.
pub fn to_do(key: &str) -> String {
    let parts = track::parts(key);
    parts
        .and_then(|parts| insights::to_do(parts.code, parts.subject))
        .unwrap_or_else(|| key.to_owned())
}

/// The finding whose cause a suggestion answers.
fn cause(parts: &track::Parts<'_>) -> Option<Rule> {
    match wins(parts.code, parts.subject)? {
        Wins::EarlierEnd | Wins::AtMost => Some(Rule::SetsTheEnd),
        // A run that ran into a limit is another matter than how long the target takes.
        Wins::Stopped => None,
    }
}

/// These findings and suggestions as one list: first what is in it, the most time first, then what
/// it leaves out. Of each, the closed ones are last.
pub fn advice(findings: &[&Finding], suggested: &[Suggested<'_>]) -> Vec<Advice> {
    let mut all: Vec<Advice> = findings.iter().enumerate().map(found).collect();
    let mut places: Vec<usize> = (0..suggested.len()).collect();
    // One of a whole run does not know the kind of its target, so it comes after those that do.
    let of_whole =
        |at: &usize| track::parts(suggested[*at].key).is_some_and(|p| p.kind == track::GATE);
    places.sort_by_key(|at| (of_whole(at), suggested[*at].rank()));
    for at in places {
        add(&mut all, findings, at, &suggested[at]);
    }
    for one in &mut all {
        one.settle(suggested);
    }
    all.sort_by_cached_key(Advice::rank);
    all
}

fn found((at, finding): (usize, &&Finding)) -> Advice {
    Advice {
        project: finding.project.clone(),
        target: finding.target.clone(),
        kind: finding.kind.clone(),
        cause: Some(finding.rule),
        title: finding.title.clone(),
        wins: Some(Ok(finding.time_ms)),
        sure: Some(finding.sure),
        open: true,
        aside: None,
        finding: Some(at),
        ways: Vec::new(),
        others: Vec::new(),
    }
}

/// Puts the suggestion with those of the same target and cause, or beside them all.
fn add(all: &mut Vec<Advice>, findings: &[&Finding], at: usize, one: &Suggested<'_>) {
    let parts = track::parts(one.key);
    let cause = parts.as_ref().and_then(cause);
    let same = |advice: &&mut Advice| {
        let Some(parts) = parts.as_ref().filter(|_| cause.is_some()) else {
            return false;
        };
        let kind = parts.kind == track::GATE || advice.kind.as_deref() == Some(parts.kind);
        let target = advice.target.as_deref() == Some(parts.target);
        advice.cause == cause && target && kind && advice.project == one.project
    };
    let list = |advice: &mut Advice| match one.aside() {
        None => advice.ways.push(at),
        Some(_) => advice.others.push(at),
    };
    if let Some(advice) = all.iter_mut().find(same) {
        if parts.is_some_and(|p| p.code == "FG6918")
            && advice.finding.is_some_and(|i| findings[i].mostly_filtered)
        {
            advice.others.push(at);
            return;
        }
        return list(advice);
    }
    let mut advice = Advice {
        project: one.project.to_owned(),
        target: parts.map(|parts| parts.target.to_owned()),
        kind: parts.map(|parts| parts.kind.to_owned()),
        cause,
        title: String::new(),
        wins: None,
        sure: None,
        open: true,
        aside: None,
        finding: None,
        ways: Vec::new(),
        others: Vec::new(),
    };
    list(&mut advice);
    all.push(advice);
}

impl Advice {
    /// Says what its suggestions make of it, once all of them are there.
    fn settle(&mut self, suggested: &[Suggested<'_>]) {
        let (ways, others) = (&self.ways, &self.others);
        if self.finding.is_none() && ways.is_empty() {
            let mut why = others.iter().filter_map(|at| suggested[*at].aside());
            let found = why.any(|why| why == Aside::NoGain);
            self.aside = Some(match found {
                true => Aside::NoGain,
                false => Aside::NotFound,
            });
        }
        let counts: Vec<&Suggested<'_>> = match self.aside {
            None => ways.iter().map(|at| &suggested[*at]).collect(),
            Some(_) => others.iter().map(|at| &suggested[*at]).collect(),
        };
        let times = counts.iter().filter_map(|one| one.wins?.ok());
        let most = times.chain(self.wins.and_then(Result::ok)).max();
        self.wins = match most {
            Some(most) => Some(Ok(most)),
            None => counts.first().and_then(|one| one.wins),
        };
        if self.finding.is_some() {
            return;
        }
        self.sure = most.map(|_| Sure::AtMost);
        self.open = counts.iter().any(|one| one.open);
        let about = About {
            kind: self.kind.as_deref().unwrap_or_default(),
            target: self.target.as_deref().unwrap_or_default(),
        };
        let first = counts.first().map_or("", |one| one.key);
        let to_do = track::parts(first).and_then(|parts| {
            // The case of one way stands with that way, because the others have cases too.
            let case = parts.subject.filter(|_| self.cause.is_none());
            insights::to_do(parts.code, case)
        });
        self.title = to_do.map_or_else(|| first.to_owned(), |to_do| format!("{about}: {to_do}"));
    }

    fn rank(&self) -> impl Ord + use<> {
        let class = match self.wins {
            Some(Ok(1..)) => 0,
            None => 1,
            Some(Err(_)) => 2,
            Some(Ok(0)) => 3,
        };
        let time = self.wins.and_then(Result::ok);
        let names = (self.project.clone(), self.title.clone());
        (
            (self.aside.is_some(), !self.open, class),
            // Of two with the same time the finding is first.
            (Reverse(time), self.finding.unwrap_or(usize::MAX)),
            names,
        )
    }
}

/// How many the list leaves out and why, such as `3 that the last run did not find any more`.
/// `None` when it leaves out none.
pub fn left_out(all: &[Advice]) -> Option<(usize, String)> {
    let of = |why: Aside| all.iter().filter(|one| one.aside == Some(why)).count();
    let (gone, no_gain) = (of(Aside::NotFound), of(Aside::NoGain));
    let gone_words = format!("{gone} that the last run did not find any more");
    let no_gain_words = format!("{no_gain} with no measured gain");
    let words = match (gone, no_gain) {
        (0, 0) => return None,
        (_, 0) => gone_words,
        (0, _) => no_gain_words,
        _ => format!("{gone_words} and {no_gain_words}"),
    };
    Some((gone + no_gain, words))
}
