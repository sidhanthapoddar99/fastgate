//! The live view's lines, made from the run's progress model while it runs and from its settled
//! document at the end. Every number comes from one of the two, so the view shows nothing an
//! agent cannot read in `--json`, and the texts are the agent mode's own words.

use super::super::agent::{self, busy_text, cases, checks, headline, place, skipped};
use crate::runview::failures::{self, Failure};
use crate::runview::model::human::{count, millis};
use crate::runview::model::{QueueSnapshot, Snapshot, TargetSnapshot};
use crate::runview::{rows, verdict::single_line};
use fastgate_base::progress::{Late, State};
use fastgate_base::{format, time};
use fastgate_tui::run::{Bar, Board, Ended, Fact, Mark, Said, Summary, Tone};
use serde_json::Value;
use std::time::Duration;

/// `Selected 14 targets in 120ms · for the changes since HEAD~1`.
pub(crate) fn selected(n: usize, took: Duration, header: &str) -> Said {
    Said {
        verb: "Selected".into(),
        tone: Tone::Accent,
        words: vec![
            Fact::plain(checks(n)),
            Fact::dim(format!("in {}", format::duration(time::millis(took)))),
        ],
        details: vec![Fact::dim(single_line(header))],
    }
}

/// `Waiting for a build lane`, or for another `what`, and why.
pub(crate) fn waiting(what: &str, why: &str) -> Said {
    Said {
        verb: "Waiting".into(),
        tone: Tone::Warn,
        words: vec![Fact::plain(format!("for {what}"))],
        details: vec![Fact::dim(single_line(why))],
    }
}

/// `Began again · the gate was stopped at its memory limit of …`.
pub(crate) fn again(why: &str) -> Said {
    Said {
        verb: "Began again".into(),
        tone: Tone::Warn,
        words: Vec::new(),
        details: vec![Fact::dim(single_line(why))],
    }
}

/// `Waited 35s for the queue`.
pub(crate) fn waited(took: Duration) -> Said {
    Said {
        verb: "Waited".into(),
        tone: Tone::Warn,
        words: vec![
            Fact::dim(format::duration(time::millis(took))),
            Fact::plain("for the queue"),
        ],
        details: Vec::new(),
    }
}

/// The board now: the queue line while the run waits, else the run's numbers and a bar per
/// running target; and the first failure from the moment it came.
pub(super) fn board(snap: &Snapshot, first: Option<&Failure>) -> Board {
    let failure = first.map(|f| format!("✗ {} {}", f.target, headline(f)));
    if let Some(queue) = &snap.queue {
        return queued(queue, failure);
    }
    let bars = snap
        .targets
        .iter()
        .filter(|t| matches!(t.state, State::Building | State::Running))
        .map(bar)
        .collect();
    Board {
        now: running(snap),
        bars,
        notes: agent::waits(snap).into_iter().chain(late(snap)).collect(),
        failure,
    }
}

/// What has gone on far over its usual time, a line each for the ones that have longest.
fn late(snap: &Snapshot) -> Vec<String> {
    const LINES: usize = 3;
    let mut late: Vec<_> = agent::all_late(snap).collect();
    late.sort_by_key(|(_, late)| late.started_ms);
    let more = late.len().saturating_sub(LINES);
    let said = |(name, late): &(&str, &Late)| {
        single_line(&late.said(name, snap.spent_ms, |ms| millis(Some(ms))))
    };
    let mut lines: Vec<String> = late.iter().take(LINES).map(said).collect();
    if more > 0 {
        lines.push(format!("{} more far over their usual time", count(more)));
    }
    lines
}

fn queued(queue: &QueueSnapshot, failure: Option<String>) -> Board {
    let wait = &queue.wait;
    let warn = |text: String| Fact::new(text, Tone::Warn);
    let start = queue.start_ms.map_or_else(
        || "start unknown".to_owned(),
        |ms| format!("~{}", millis(Some(ms))),
    );
    let notes = wait
        .holders
        .iter()
        .map(|h| {
            format!(
                "behind {} {} {} of {}",
                h.project,
                h.target,
                millis(Some(h.running_ms)),
                millis(h.usual_ms)
            )
        })
        .collect();
    Board {
        now: Said {
            verb: "Waiting".into(),
            tone: Tone::Warn,
            words: vec![warn(format!("for the queue: {}", place(wait)))],
            details: vec![
                warn(format!(
                    "needs {} cores and {}",
                    wait.threads,
                    wait.memory_text()
                )),
                warn(start),
                Fact::dim(single_line(&wait.why)),
            ],
        },
        bars: Vec::new(),
        notes,
        failure,
    }
}

/// `Running 9/14 targets · 812/1,203 cases · 1 failed · 1m02s · ~40s left`, or `Starting` before
/// any target has.
fn running(snap: &Snapshot) -> Said {
    let started = snap.targets.iter().any(|t| t.state != State::Queued);
    let cases = match snap.cases.expected {
        Some(expected) => format!("{}/{} cases", count(snap.cases.done), count(expected)),
        None => cases(snap.cases.done),
    };
    let tested = snap.targets_total > 0;
    let mut details: Vec<Fact> = tested.then(|| Fact::plain(cases)).into_iter().collect();
    details.extend(failed(snap.cases.failed));
    details.push(Fact::dim(millis(Some(snap.spent_ms))));
    details.push(Fact::dim(left(snap.left_ms, "time left unknown")));
    let (verb, words) = if !tested {
        // A gate whose changes reach no test.
        ("Running", vec![Fact::plain("the checks")])
    } else if started {
        let done = format!("{}/{}", snap.targets_ended, checks(snap.targets_total));
        ("Running", vec![Fact::plain(done)])
    } else {
        ("Starting", vec![Fact::plain(checks(snap.targets_total))])
    };
    Said {
        verb: verb.into(),
        tone: Tone::Accent,
        words,
        details,
    }
}

fn bar(t: &TargetSnapshot) -> Bar {
    if t.unit {
        return Bar {
            name: t.name.clone(),
            done: None,
            details: vec![Fact::dim(millis(Some(t.spent_ms)))],
        };
    }
    let running = t.state == State::Running;
    let done = t
        .expected
        .filter(|e| running && *e > 0)
        .map(|e| t.done as f64 / e as f64);
    let mut details = vec![match (running, t.expected) {
        (false, _) => Fact::dim("building"),
        (true, Some(e)) => Fact::plain(format!("{}/{}", count(t.done), count(e))),
        (true, None) => Fact::plain(cases(t.done)),
    }];
    details.extend(failed(t.failed));
    details.push(Fact::dim(millis(Some(t.spent_ms))));
    details.push(Fact::dim(left(t.left_ms, "left unknown")));
    Bar {
        name: t.name.clone(),
        done,
        details,
    }
}

fn failed(n: usize) -> Option<Fact> {
    (n > 0).then(|| Fact::new(format!("{} failed", count(n)), Tone::Bad))
}

fn left(ms: Option<u64>, unknown: &str) -> String {
    ms.map_or_else(
        || unknown.to_owned(),
        |ms| format!("~{} left", millis(Some(ms))),
    )
}

/// What stays when the run ends: a line per target, the open warnings, the verdict, `next` and the log.
pub(super) fn summary(doc: &Value, log: Option<&str>) -> Summary {
    let fails = failures::from_document(doc);
    let mut ended: Vec<Ended> = rows(doc, "targets")
        .map(|t| target(doc, t, &fails))
        .collect();
    for name in rows(&doc["stopped"], "untouched_targets").filter_map(Value::as_str) {
        if !ended.iter().any(|t| t.name == name) {
            ended.push(not_run(name, "not run"));
        }
    }
    // The notes of the error that the verdict names, such as the tests that ran until a stop.
    let notes = crate::runview::faults::verdict_notes(doc).into_iter();
    let notes = notes.filter_map(|line| line.trim().strip_prefix("= ").map(str::to_owned));
    let kinds = crate::runview::kinds::told(doc).into_iter();
    let kinds =
        kinds.flat_map(|(kind, said)| said.into_iter().map(move |line| (kind.clone(), line)));
    let mut tail: Vec<(String, String)> = kinds.collect();
    let notes = notes
        .chain(crate::runview::skip_list::lines(doc))
        .chain(crate::runview::untested::lines(doc))
        .filter_map(|line| {
            let (label, text) = line.split_once(": ")?;
            Some((label.to_owned(), text.to_owned()))
        });
    tail.extend(notes);
    tail.extend(agent::cache_information(doc).map(|line| ("cache".to_owned(), line)));
    let end = crate::runview::costs::chain_line(doc);
    tail.extend(end.map(|line| ("end".to_owned(), line)));
    let queue = crate::runview::costs::queue_wait_line(doc);
    tail.extend(queue.map(|line| ("queue".to_owned(), line)));
    let unopened = crate::runview::costs::run_notice_lines(doc).into_iter();
    tail.extend(unopened.map(|line| ("reuse".to_owned(), line)));
    let waited = crate::runview::waited::lines(doc).into_iter();
    tail.extend(waited.map(|line| ("waited".to_owned(), line)));
    if doc["next_action"].is_object() {
        let next = agent::next_line(doc);
        let text = next.strip_prefix("next: ").unwrap_or(&next);
        tail.push(("next".to_owned(), text.to_owned()));
    }
    tail.extend(log.map(|path| ("log".to_owned(), path.to_owned())));
    tail.extend(crate::fault::for_person(doc).map(|line| ("fault".to_owned(), line)));
    Summary {
        targets: ended,
        warnings: crate::warnings::of_document(doc),
        verdict: verdict(doc),
        tail,
    }
}

fn not_run(name: &str, why: &str) -> Ended {
    Ended {
        mark: Mark::NotRun,
        name: name.to_owned(),
        details: vec![Fact::dim(why)],
        failure: None,
    }
}

fn target(doc: &Value, t: &Value, fails: &[Failure]) -> Ended {
    let name = t["name"].as_str().unwrap_or_default();
    let mark = match t["status"].as_str() {
        Some("passed") => Mark::Passed,
        Some("failed") => Mark::Failed,
        Some("no_tests") => return not_run(name, "no tests"),
        _ => return not_run(name, "not run"),
    };
    let mut details: Vec<Fact> = case_fact(&t["cases"]).into_iter().collect();
    if let Some(origin) = t["reused"]["origin"].as_str() {
        details.push(Fact::dim(format!("reused from {}", single_line(origin))));
    }
    details.extend(crate::runview::cached::text([t]).map(Fact::dim));
    if let Some(wall) = t["wall_ms"].as_f64().filter(|ms| *ms > 0.0) {
        details.push(Fact::dim(format::duration(wall as u64)));
    }
    let failure = (mark == Mark::Failed).then(|| {
        fails.iter().find(|f| f.target == name).map_or_else(
            || {
                let log = t["log"].as_str().filter(|l| !l.is_empty());
                crate::runview::faults::of_target(doc, name)
                    .or_else(|| Some(format!("see {}", log?)))
                    .unwrap_or_else(|| "see the run's log".to_owned())
            },
            |f| {
                let left = f.left_running.as_ref();
                let left = left.map(|left| format!("\n{}", left.said("the case")));
                headline(f) + left.as_deref().unwrap_or_default()
            },
        )
    });
    Ended {
        mark,
        name: name.to_owned(),
        details,
        failure,
    }
}

/// `600 cases`, `600 cases, 2 skipped, 9 overlap`, or `600 cases, 3 failed` in red.
fn case_fact(tally: &Value) -> Option<Fact> {
    let selected = tally["selected"].as_u64()? as usize;
    let overlap = crate::runview::overlap::text(tally);
    let said = |more: Option<String>| {
        let all = [cases(selected)].into_iter().chain(more).chain(overlap);
        all.collect::<Vec<_>>().join(", ")
    };
    Some(match tally["failed"].as_u64().unwrap_or(0) as usize {
        0 => Fact::plain(said(skipped(tally))),
        f => Fact::new(said(Some(format!("{} failed", count(f)))), Tone::Bad),
    })
}

/// `Passed 14 targets in 1m42s · 1,203 cases · threads 8 to 32 of 32, 4% used · idle 35% of the time`.
fn verdict(doc: &Value) -> Said {
    let v = &doc["verdict"];
    let n = |key: &str| v["targets"][key].as_u64().unwrap_or(0) as usize;
    let took = Fact::dim(format!("in {}", millis(v["elapsed_ms"].as_u64())));
    let reason = v["reason"].as_str().map(single_line).unwrap_or_default();
    let mut details = Vec::new();
    let (verb, tone, words) = match v["state"].as_str() {
        Some("green") => (
            "Passed",
            Tone::Ok,
            vec![Fact::plain(checks(n("selected"))), took],
        ),
        Some("red") if n("failed") > 0 => {
            let what = format!("{} of {}", count(n("failed")), checks(n("selected")));
            ("Failed", Tone::Bad, vec![Fact::plain(what), took])
        }
        Some("red") => (
            "Failed",
            Tone::Bad,
            vec![Fact::plain(checks(n("selected"))), took],
        ),
        Some("no_work") => {
            details.push(took);
            ("No work", Tone::Warn, vec![Fact::plain(reason)])
        }
        _ => {
            details.push(took);
            ("Could not run", Tone::Bad, vec![Fact::plain(reason)])
        }
    };
    counted(doc, &mut details);
    Said {
        verb: verb.into(),
        tone,
        words,
        details,
    }
}

/// The verdict's counts: the cases, what did not run, and how busy the run kept the
/// CPU.
fn counted(doc: &Value, details: &mut Vec<Fact>) {
    let n = |key: &str| doc["verdict"]["targets"][key].as_u64().unwrap_or(0) as usize;
    details.extend(case_fact(&doc["cases"]).filter(|_| n("selected") > 0));
    if n("not_run") > 0 {
        details.push(Fact::dim(format!("{} not run", count(n("not_run")))));
    }
    let reused = crate::runview::reused::text(&doc["targets"]);
    let ran = reused.is_none() || doc["width"].as_u64() != Some(0);
    details.extend(reused.map(Fact::plain));
    if ran && doc["targets"].as_array().is_some_and(|t| !t.is_empty()) {
        details.push(Fact::dim(busy_text(doc)));
    }
}
