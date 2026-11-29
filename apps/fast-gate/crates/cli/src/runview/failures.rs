//! The failures part of a run's output, sized for an agent: per failing case its place, the first
//! lines of its cause and the command that reruns it alone; repeated causes collapsed; the whole
//! part capped at a number of lines, with the log named for the rest.

use crate::frame::usage_error::quote;
use fast_gate_run::session::TargetReport;
use fast_gate_run::verdict::{CaseStatus, Judged, Why};
use serde::Serialize;

/// The lines of a cause shown per case.
const CAUSE_LINES: usize = 6;

/// One failing case as an agent reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    pub target: String,
    pub case: String,
    pub status: CaseStatus,
    pub why: Option<Why>,
    pub duration_ms: Option<f64>,
    /// `file:line:column` of the panic or assertion, when the output names one.
    pub location: Option<String>,
    /// The first lines of the cause.
    pub cause: Vec<String>,
    /// Other cases in the same target that failed with the same cause.
    pub same_cause: Vec<String>,
    pub rerun: String,
    pub log: String,
}

/// Every failing or unjudged case of these targets, with repeated causes collapsed.
pub fn collect(targets: &[TargetReport]) -> Vec<Failure> {
    let mut out: Vec<Failure> = Vec::new();
    for t in targets {
        for c in t.cases.iter().filter(|c| c.status != CaseStatus::Passed) {
            let f = failure(t, c);
            match out
                .iter_mut()
                .find(|o| o.target == f.target && !f.cause.is_empty() && o.cause == f.cause)
            {
                Some(first) => first.same_cause.push(f.case),
                None => out.push(f),
            }
        }
    }
    out
}

fn failure(t: &TargetReport, c: &Judged) -> Failure {
    let text = format!(
        "{}\n{}",
        c.result.message.as_deref().unwrap_or_default(),
        c.result.output
    );
    let (location, cause) = cause(&text, c.why);
    let test = c.result.id.0.rsplit(' ').next().unwrap_or(&c.result.id.0);
    Failure {
        target: t.name.clone(),
        case: c.result.id.0.clone(),
        status: c.status,
        why: c.why,
        duration_ms: c.result.duration.map(|d| d.as_secs_f64() * 1000.0),
        location,
        cause,
        same_cause: Vec::new(),
        rerun: format!("fast-gate run {} --filter {}", t.name, quote(test)),
        log: t.log.display().to_string(),
    }
}

/// The place and the first lines of the cause. A Rust panic is `panicked at <place>:` and the
/// message after it; anything else is its first lines that say something.
fn cause(text: &str, why: Option<Why>) -> (Option<String>, Vec<String>) {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let panic = lines.iter().position(|l| l.contains("panicked at "));
    let (location, rest): (Option<String>, &[&str]) = match panic {
        Some(i) => {
            let at = lines[i].split("panicked at ").nth(1).unwrap_or_default();
            let place = at.trim_end_matches(':').to_owned();
            (Some(place), &lines[i + 1..])
        }
        None => (None, &lines[..]),
    };
    let mut cause: Vec<String> = rest
        .iter()
        .take_while(|l| panic.is_none() || !ends_panic(l))
        .filter(|l| !l.trim().is_empty())
        .filter(|l| !is_harness_noise(l))
        .take(CAUSE_LINES)
        .map(|l| (*l).to_owned())
        .collect();
    if cause.is_empty() {
        cause.push(
            match why {
                Some(Why::OverBudget) => "it passed, but over its time budget",
                Some(Why::TimedOut) => "stopped at its time cap: three times its budget",
                Some(Why::NoResult) => "selected, but the runner reported no result for it",
                _ => "it failed with no output",
            }
            .to_owned(),
        );
    }
    (location, cause)
}

/// The line after a panic's message: the backtrace hint or the backtrace itself.
fn ends_panic(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("note: run with `RUST_BACKTRACE") || l.starts_with("stack backtrace:")
}

/// Lines the Rust test harness and nextest's report print around every test, which say nothing
/// about the cause.
fn is_harness_noise(line: &str) -> bool {
    let l = line.trim();
    l.starts_with("running ")
        || l.starts_with("test result:")
        || l.starts_with("test ") && (l.ends_with("... FAILED") || l.ends_with("... ok"))
        || l == "failures:"
        || l == "(stdout and stderr are combined)"
        || l.starts_with("---- ")
        || l.starts_with("thread '") && l.contains("panicked at")
}

/// The failures as text, at most `max` lines, and whether some were cut.
pub fn text(failures: &[Failure], max: usize) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    for f in failures {
        let time = f
            .duration_ms
            .map(|ms| format!(", {:.2}s", ms / 1000.0))
            .unwrap_or_default();
        let why = f
            .why
            .map(|w| format!("{w:?}").to_lowercase())
            .unwrap_or_default();
        lines.push(format!(
            "FAIL {} {} ({}{time})",
            f.target,
            f.case,
            why.replace("overbudget", "over budget")
                .replace("timedout", "timed out")
                .replace("noresult", "no result")
        ));
        if let Some(at) = &f.location {
            lines.push(format!("  at {at}"));
        }
        lines.extend(f.cause.iter().map(|l| format!("  {l}")));
        if !f.same_cause.is_empty() {
            lines.push(format!(
                "  same cause in {} more: {}",
                f.same_cause.len(),
                shorten(&f.same_cause)
            ));
        }
        lines.push(format!("  rerun: {}", f.rerun));
    }
    let truncated = lines.len() > max;
    lines.truncate(max);
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    (out, truncated)
}

fn shorten(cases: &[String]) -> String {
    let shown: Vec<&str> = cases.iter().take(3).map(String::as_str).collect();
    let more = cases.len().saturating_sub(3);
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANIC: &str = "\nrunning 1 test\ntest tests::fails ... FAILED\n\nthread 'tests::fails' (12) panicked at src/lib.rs:5:26:\nassertion `left == right` failed: one is not two\n  left: 1\n right: 2\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n";

    #[test]
    fn a_panic_gives_its_place_and_message() {
        let (at, cause) = cause(PANIC, Some(Why::Failed));
        assert_eq!(at.as_deref(), Some("src/lib.rs:5:26"));
        assert_eq!(
            cause,
            [
                "assertion `left == right` failed: one is not two",
                "  left: 1",
                " right: 2"
            ]
        );
    }

    #[test]
    fn the_text_is_capped() {
        let f = Failure {
            target: "t".into(),
            case: "b x".into(),
            status: CaseStatus::Failed,
            why: Some(Why::Failed),
            duration_ms: Some(10.0),
            location: Some("a.rs:1:1".into()),
            cause: vec!["boom".into()],
            same_cause: vec!["b y".into()],
            rerun: "fast-gate run t --filter x".into(),
            log: "/l".into(),
        };
        let (all, cut) = text(std::slice::from_ref(&f), 30);
        assert!(!cut);
        assert_eq!(all.lines().count(), 5, "{all}");
        let (short, cut) = text(&[f.clone(), f], 6);
        assert!(cut);
        assert_eq!(short.lines().count(), 6);
    }
}
