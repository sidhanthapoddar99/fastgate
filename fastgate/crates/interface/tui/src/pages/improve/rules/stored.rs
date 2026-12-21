//! What each project's own analysis stored when its last run ended. A test that the others wait
//! for has a saving that can be worked out; the rest stay as they are, without a number.

use super::{Followed, Saved, Suggestion, Try, Unit, Week, about};
use crate::copy::quote;
use crate::fmt;
use fastgate_status::{Insight, InsightProject, UnitKind};

const LONG_POLE: &str = "FG6910";
const TREND: &str = "FG6914";
const SPLIT: &str = "FG6918";

/// Why most stored suggestions have no saving.
const NAMES_ONLY: &str = "This analysis names what to look at. It measures no saving.";
/// Why a long test has none: its numbers miss what the others would take, or the full runs.
const POLE_UNKNOWN: &str = "Nothing measured says what the other tests would take without it.";
/// Why a split has none.
const SPLIT_PAYS: &str = "A split pays off when a change reaches only some of the groups, so \
                          what it saves depends on what changes.";

pub(super) fn all(week: &Week<'_>) -> Vec<Suggestion> {
    let Ok(stored) = week.cx.insights() else {
        return Vec::new();
    };
    let shown = stored.projects.iter().filter(|p| week.cx.shows(&p.project));
    let each = shown.flat_map(|p| p.suggestions.iter().map(move |s| (p, s)));
    // Speed compares weeks and this analysis compares runs, so one target would be named twice,
    // with two numbers.
    let twice = |project: &str, s: &Insight| {
        s.code == TREND && week.is_slower(project, kind(s.kind), &s.target)
    };
    each.filter(|(p, s)| !twice(&p.project, s))
        .map(|(p, s)| {
            let mut made = one(week, &p.project, s);
            follow(week, p, s, &mut made);
            made
        })
        .collect()
}

/// The history of the analysis' own slowdown of `unit`, which Speed's slowdown stands for, so
/// one target keeps one history and one status.
pub(super) fn trend_of(week: &Week<'_>, unit: &Unit, made: &mut Suggestion) {
    let Ok(stored) = week.cx.insights() else {
        return;
    };
    let mut projects = stored.projects.iter().filter(|p| p.project == unit.project);
    let found = projects.find_map(|p| {
        let mut trends = p.suggestions.iter().filter(|s| s.code == TREND);
        let s = trends.find(|s| kind(s.kind) == unit.kind && s.target == unit.target)?;
        Some((p, s))
    });
    if let Some((p, s)) = found {
        let seen = made.seen.take();
        follow(week, p, s, made);
        // Speed's own numbers say more than a count of analyses.
        made.seen = seen.or(made.seen.take());
    }
}

/// Its history, when the store keeps one: how often an analysis held it, since when, and its
/// status.
fn follow(week: &Week<'_>, p: &InsightProject, s: &Insight, made: &mut Suggestion) {
    let key = s.key();
    let Some(tracked) = p.tracked.iter().find(|t| t.key == key) else {
        return;
    };
    let since = i64::try_from(tracked.first_ms).map(|ms| week.cx.facts.time.short(ms));
    made.seen = Some(match since {
        Ok(since) => format!("{}× since {since}", tracked.seen),
        Err(_) => format!("{}×", tracked.seen),
    });
    made.followed = Some(Followed {
        project: p.project.clone(),
        tracked: tracked.clone(),
    });
}

fn kind(kind: UnitKind) -> &'static str {
    kind.word()
}

fn one(week: &Week<'_>, project: &str, s: &Insight) -> Suggestion {
    let unit = Unit {
        project: project.to_owned(),
        kind: kind(s.kind).to_owned(),
        target: s.target.clone(),
    };
    let place = week.place(&unit);
    let first = (!s.next.is_empty()).then(|| {
        let words: Vec<String> = s.next.iter().map(|word| quote(word)).collect();
        Try {
            command: words.join(" "),
            folder: week.folder_of(project),
            says: says(&s.next),
        }
    });
    let rule = format!("{}:{}", s.code, s.subject.as_deref().unwrap_or(""));
    let (headline, rest) = told(&s.message);
    let mut made = Suggestion {
        why: rest,
        first,
        ..Suggestion::new(&rule, &unit, place, headline)
    };
    if s.code == LONG_POLE {
        split(week, s, &unit, &mut made);
    }
    if made.saves.time.is_none() {
        made.unknown = Some(match s.code.as_str() {
            SPLIT => SPLIT_PAYS,
            LONG_POLE => POLE_UNKNOWN,
            _ => NAMES_ONLY,
        });
    }
    made
}

/// The first sentence, which says what to do, and what is left to say. A long one is cut in the
/// table, so then all of it is told again.
fn told(message: &str) -> (String, String) {
    const SHORT: usize = 42;
    let (first, rest) = message.split_once(". ").unwrap_or((message, ""));
    let first = first.trim_end_matches('.');
    let rest = if fmt::cells(first) > SHORT {
        message
    } else {
        rest
    };
    (first.to_owned(), rest.to_owned())
}

/// `14.2s`, so that the two times give the difference beside them.
fn tenths(ms: u64) -> String {
    if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        fmt::took(ms)
    }
}

fn says(next: &[String]) -> &'static str {
    match next.get(1).map(String::as_str) {
        Some("times") => crate::copy::SLOWEST,
        Some("plan") => "Shows what a run would start, and what each part needs.",
        Some("status") => "Shows what was measured, with this suggestion's own numbers.",
        _ => "",
    }
}

/// A run cannot end before its longest test does, so a shorter one lets the others set the end.
/// When the numbers are those of one test program, the other programs can set it just as well.
fn split(week: &Week<'_>, s: &Insight, unit: &Unit, made: &mut Suggestion) {
    made.change = "Split a test that the others wait for".into();
    let number = |key: &str| s.evidence.get(key).copied();
    if number("program_scope") != Some(0) {
        return of_program(s, made);
    }
    let found = number("median_ms").zip(number("peer_floor_ms"));
    let row = week.speed_of(&unit.project, &unit.kind, &unit.target);
    let (Some((test, floor)), Some(row)) = (found, row) else {
        return;
    };
    let by = test.saturating_sub(floor);
    let runs = row.whole_runs as u64;
    if by == 0 || runs == 0 {
        return;
    }
    let time = week.a_day(by as f64, runs);
    made.saves = Saved {
        time: Some(time),
        ..Saved::default()
    };
    made.now = Some(week.takes(row));
    if let Some(name) = &s.subject {
        made.why = format!(
            "{name} takes {}. All the others could be done in {}.",
            tenths(test),
            tenths(floor)
        );
    }
    made.worked = Some(format!(
        "{} less for each of its {} is {} a day.",
        tenths(by),
        fmt::count(runs, "full run", "full runs"),
        about(time)
    ));
}

/// Names the test and promises nothing. A Rust test is named `program test`.
fn of_program(s: &Insight, made: &mut Suggestion) {
    let subject = s.subject.as_deref().unwrap_or_default();
    let program = match subject.split_once(' ') {
        Some((program, _)) => format!("program {program}"),
        None => "one program".into(),
    };
    made.change = format!("Split the longest test of {program}");
    if let Some(test) = s.evidence.get("median_ms") {
        made.why = format!(
            "{subject} takes {}. The target's other programs can take as long, so nothing says \
             how much a run would gain.",
            tenths(*test)
        );
    }
}
