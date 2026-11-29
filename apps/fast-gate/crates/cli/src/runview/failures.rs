//! The failures part of a run's output, sized for an agent: per failing case its place, the first
//! lines of its cause and the command that reruns it alone; repeated causes collapsed; the whole
//! part capped at a number of lines, with the log named for the rest.

use crate::frame::usage_error::quote;
use fast_gate_run::session::TargetReport;
use fast_gate_run::verdict::{CaseStatus, Judged, Why};
use serde::Serialize;

/// The lines of a cause shown per case.
const CAUSE_LINES: usize = 6;

/// The characters of one cause line shown, so one huge assertion cannot fill the output.
const LINE_CHARS: usize = 240;

/// The most failures the JSON document lists, and the most other cases one failure names.
pub const MAX_FAILURES: usize = 100;
const MAX_SAME_CAUSE: usize = 20;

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
    /// The first lines of the cause, each cut to a bounded length.
    pub cause: Vec<String>,
    /// Lines or characters of the cause were left out; the log holds them.
    pub cause_cut: bool,
    /// Other cases in the same target that failed the same way, at most `MAX_SAME_CAUSE`.
    pub same_cause: Vec<String>,
    /// How many other cases failed the same way, more than `same_cause` lists when it is full.
    pub same_cause_count: usize,
    pub rerun: String,
    pub log: String,
}

/// Every failing or unjudged case of these targets, with repeated causes collapsed: the same
/// target, place, kind and text. `run` is how the run was started, such as `fast-gate run
/// --config x.toml`, so each rerun reads the same config.
pub fn collect(targets: &[TargetReport], run: &str) -> Vec<Failure> {
    let mut out: Vec<Failure> = Vec::new();
    for t in targets {
        for c in t.cases.iter().filter(|c| c.status != CaseStatus::Passed) {
            let f = failure(t, c, run);
            let same = |o: &&mut Failure| {
                o.target == f.target
                    && !f.cause.is_empty()
                    && o.cause == f.cause
                    && o.location == f.location
                    && o.why == f.why
            };
            match out.iter_mut().find(same) {
                Some(first) => {
                    first.same_cause_count += 1;
                    if first.same_cause.len() < MAX_SAME_CAUSE {
                        first.same_cause.push(f.case);
                    }
                }
                None => out.push(f),
            }
        }
    }
    out
}

fn failure(t: &TargetReport, c: &Judged, run: &str) -> Failure {
    let text = format!(
        "{}\n{}",
        c.result.message.as_deref().unwrap_or_default(),
        c.result.output
    );
    let (location, cause, cause_cut) = cause(&text, c.why);
    // A runner that can run one case reruns exactly this one; a command reruns whole.
    let rerun = if t.filterable {
        format!("{run} {} --case {}", t.name, quote(&c.result.id.0))
    } else {
        format!("{run} {}", t.name)
    };
    Failure {
        target: t.name.clone(),
        case: c.result.id.0.clone(),
        status: c.status,
        why: c.why,
        duration_ms: c.result.duration.map(|d| d.as_secs_f64() * 1000.0),
        location,
        cause,
        cause_cut,
        same_cause: Vec::new(),
        same_cause_count: 0,
        rerun,
        log: t.log.display().to_string(),
    }
}

/// The place and the first lines of the cause. A Rust panic is `panicked at <place>:` and the
/// message after it; anything else is its first lines that say something.
fn cause(text: &str, why: Option<Why>) -> (Option<String>, Vec<String>, bool) {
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
    let said: Vec<&str> = rest
        .iter()
        .take_while(|l| panic.is_none() || !ends_panic(l))
        .filter(|l| !l.trim().is_empty())
        .filter(|l| !is_harness_noise(l))
        .copied()
        .collect();
    let mut cut = said.len() > CAUSE_LINES;
    let mut cause: Vec<String> = said
        .iter()
        .take(CAUSE_LINES)
        .map(|l| match l.char_indices().nth(LINE_CHARS) {
            Some((at, _)) => {
                cut = true;
                format!("{}…", &l[..at])
            }
            None => (*l).to_owned(),
        })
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
    (location, cause, cut)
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

/// The failures as text, at most `max` lines, and whether some were cut. A failure is shown whole
/// or not at all, so its rerun line is never cut off; the first is always shown.
pub fn text(failures: &[Failure], max: usize) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    for (n, f) in failures.iter().enumerate() {
        let block = block(f);
        if n > 0 && lines.len() + block.len() > max {
            truncated = true;
            break;
        }
        truncated |= f.cause_cut;
        lines.extend(block);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    (out, truncated)
}

/// One failure's lines.
fn block(f: &Failure) -> Vec<String> {
    let time = f
        .duration_ms
        .map(|ms| format!(", {:.2}s", ms / 1000.0))
        .unwrap_or_default();
    let why = f
        .why
        .map(|w| format!("{w:?}").to_lowercase())
        .unwrap_or_default();
    let mut lines = vec![format!(
        "FAIL {} {} ({}{time})",
        f.target,
        f.case,
        why.replace("overbudget", "over budget")
            .replace("timedout", "timed out")
            .replace("noresult", "no result")
            .replace("notime", "no time")
    )];
    if let Some(at) = &f.location {
        lines.push(format!("  at {at}"));
    }
    lines.extend(f.cause.iter().map(|l| format!("  {l}")));
    if f.cause_cut {
        lines.push(format!("  … the rest is in {}", f.log));
    }
    if f.same_cause_count > 0 {
        lines.push(format!(
            "  same cause in {} more: {}",
            f.same_cause_count,
            shorten(&f.same_cause, f.same_cause_count)
        ));
    }
    lines.push(format!("  rerun: {}", f.rerun));
    lines
}

fn shorten(cases: &[String], count: usize) -> String {
    let shown: Vec<&str> = cases.iter().take(3).map(String::as_str).collect();
    let more = count.saturating_sub(shown.len());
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
        let (at, cause, cut) = cause(PANIC, Some(Why::Failed));
        assert!(!cut);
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
            cause_cut: false,
            same_cause: vec!["b y".into()],
            same_cause_count: 1,
            rerun: "fast-gate run t --case 'b x'".into(),
            log: "/l".into(),
        };
        let (all, cut) = text(std::slice::from_ref(&f), 30);
        assert!(!cut);
        assert_eq!(all.lines().count(), 5, "{all}");
        let (short, cut) = text(&[f.clone(), f], 6);
        assert!(cut);
        assert_eq!(
            short.lines().count(),
            5,
            "the second failure is left out whole"
        );
        assert!(
            short.ends_with("rerun: fast-gate run t --case 'b x'\n"),
            "{short}"
        );
    }

    #[test]
    fn a_huge_assertion_is_cut_and_marked() {
        let huge = format!(
            "thread 'x' panicked at a.rs:1:1:\n{}\n",
            "y".repeat(1_000_000)
        );
        let (_, cause, cut) = cause(&huge, Some(Why::Failed));
        assert!(cut);
        assert!(
            cause[0].chars().count() <= LINE_CHARS + 1,
            "{}",
            cause[0].len()
        );
        let many: String = (0..20).map(|i| format!("line {i}\n")).collect();
        assert!(
            cause_of(&many).2,
            "lines past the sixth are marked as left out"
        );
    }

    fn cause_of(text: &str) -> (Option<String>, Vec<String>, bool) {
        cause(text, Some(Why::Failed))
    }
}
