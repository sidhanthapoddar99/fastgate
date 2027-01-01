//! What is known of a fault in the JSON report, and the one line that an agent or a person reads.

use super::Kind;
use super::notes::{Note, Reported, State};
use crate::frame::folder;
use fastgate_analytics::local_time;
use serde_json::{Value, json};
use std::io::IsTerminal;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// What this computer noted of a kind, as the fastgate `version` sees it at `now_ms`.
pub(super) fn note(note: &Note, version: &str, now_ms: u64) -> Value {
    let state = match note.state(version) {
        State::Open => "open",
        State::Reported => "reported",
        State::Declined => "declined",
    };
    let Note {
        seen,
        reported,
        declined,
    } = note;
    json!({
        "state": state,
        "said": said(note, version, now_ms),
        "seen": {
            "times": seen.times,
            "first_ms": seen.first_ms,
            "last_ms": seen.last_ms,
            "version": seen.version,
        },
        "reported": reported.as_ref().map(|report| json!({
            "at_ms": report.at_ms, "version": report.version, "url": report.url,
        })),
        "declined": declined.as_ref().map(|no| json!({"at_ms": no.at_ms})),
    })
}

/// Where a kind stands, in a few words.
fn said(note: &Note, version: &str, now_ms: u64) -> String {
    let on = |at_ms: Option<u64>| {
        let day = at_ms.and_then(|at_ms| day(at_ms, now_ms));
        day.map_or_else(String::new, |day| format!(" on {day}"))
    };
    match (note.state(version), &note.reported) {
        (State::Declined, _) => {
            let no = note.declined.as_ref().and_then(|no| no.at_ms);
            format!("the user said no{}", on(no))
        }
        (State::Reported, report) => {
            let report = report.clone().unwrap_or_default();
            let url = report
                .url
                .map_or_else(String::new, |url| format!(": {url}"));
            format!("reported{}{url}", on(report.at_ms))
        }
        (State::Open, None) => format!("not reported yet ({})", times(note, now_ms)),
        (State::Open, Some(report)) => older(report, version, &on(report.at_ms)),
    }
}

/// It was reported for an older version than this one, which still shows it.
fn older(report: &Reported, version: &str, on: &str) -> String {
    let of = report.version.as_deref().unwrap_or("an older version");
    let url = report.url.as_deref();
    let url = url.map_or_else(String::new, |url| format!(" ({url})"));
    format!("reported for {of}{on}{url}, and {version} still shows it")
}

fn times(note: &Note, now_ms: u64) -> String {
    let since = || day(note.seen.first_ms, now_ms).map(|day| format!(" since {day}"));
    match note.seen.times {
        0 | 1 => "seen for the first time".to_owned(),
        times => format!("seen {times} times{}", since().unwrap_or_default()),
    }
}

/// The local day of `at_ms`, such as `1 January`, with its year when that is not the year of
/// `now_ms`. `None` when the system cannot tell it.
fn day(at_ms: u64, now_ms: u64) -> Option<String> {
    let [at, now] = [at_ms, now_ms].map(|ms| {
        let minute = local_time::minute(i64::try_from(ms).ok()?).ok()?;
        let (date, _) = minute.split_once(' ')?;
        let (year, rest) = date.split_once('-')?;
        let (month, day) = rest.split_once('-')?;
        let month: usize = month.parse().ok()?;
        let month = MONTHS.get(month.checked_sub(1)?)?;
        let day: u32 = day.parse().ok()?;
        Some((year.to_owned(), format!("{day} {month}")))
    });
    let ((year, day), (this_year, _)) = (at?, now?);
    Some(match year == this_year {
        true => day,
        false => format!("{day} {year}"),
    })
}

/// The question about a fault, and the commands for a yes and for a no. `run` names the run when its
/// report is kept.
pub(super) fn question(kind: Kind, title: &str, run: Option<&str>) -> Value {
    let name = kind.name();
    let run = run.map_or_else(String::new, |id| format!(" --run {id}"));
    let draft = format!("fastgate report draft --fault {name}{run}");
    json!({
        "question": format!("report to fastgate's GitHub that {}?", inside(title)),
        "yes": [folder::command(&draft), "fastgate report send <file> --yes"],
        "no": format!("fastgate report decline {name}"),
    })
}

/// A title as it stands inside a sentence.
fn inside(title: &str) -> String {
    match title.split_once(' ') {
        Some((first @ ("A" | "The"), rest)) => format!("{} {rest}", first.to_lowercase()),
        _ => title.to_owned(),
    }
}

/// The line for whoever reads stdout: a person at a terminal, an agent behind a pipe.
pub(crate) fn for_reader(doc: &Value) -> Option<String> {
    match std::io::stdout().is_terminal() {
        true => for_person(doc),
        false => for_agent(doc),
    }
}

/// What a line says of a fault.
struct Words<'a> {
    title: &'a str,
    said: &'a str,
    /// The commands for an answer: the two for a yes, and the one for a no.
    ask: Option<[&'a str; 3]>,
}

impl<'a> Words<'a> {
    /// `None` when nobody is to be told.
    fn of(doc: &'a Value) -> Option<Self> {
        let fault = &doc["fault"];
        let (note, ask) = (&fault["note"], &fault["ask"]);
        let commands = [&ask["yes"][0], &ask["yes"][1], &ask["no"]].map(Value::as_str);
        let ask = match commands {
            [Some(draft), Some(send), Some(no)] => Some([draft, send, no]),
            _ => None,
        };
        let told = ask.is_some() || note["state"] == "reported";
        told.then_some(Self {
            title: fault["title"].as_str()?,
            said: note["said"].as_str()?,
            ask,
        })
    }
}

/// The line for an agent, which decides when to put the question to its user.
pub(crate) fn for_agent(doc: &Value) -> Option<String> {
    let Words { title, said, ask } = Words::of(doc)?;
    let title = inside(title);
    Some(match ask {
        Some([draft, send, no]) => format!(
            "fastgate's own fault, {said}: {title}. You decide when to ask the user for a yes or \
             no. yes: {draft}, then {send} · no: {no}"
        ),
        None => format!("fastgate's own fault: {title}. It was {said}"),
    })
}

/// The shorter line for a person at a terminal.
pub(crate) fn for_person(doc: &Value) -> Option<String> {
    let Words { title, said, ask } = Words::of(doc)?;
    Some(match ask {
        Some([draft, _, no]) => format!(
            "{title}. This is fastgate's own fault, {said}. Report it: {draft} · never show it \
             again: {no}"
        ),
        None => format!("{title}. This is fastgate's own fault. It was {said}"),
    })
}
