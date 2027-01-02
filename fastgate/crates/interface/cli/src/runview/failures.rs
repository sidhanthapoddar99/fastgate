//! The failures part of a run's output, sized for an agent: per failing case its place, the first
//! lines of its cause and a command to rerun it. Repeated causes are collapsed. The output is
//! capped at a number of lines and names the log for the rest.

use crate::frame::usage_error::quote;
use fastgate_exec::process::left::Left;
use fastgate_lang_rust::runner::is_doc;
use fastgate_run::judge::said::{Folders, lead};
use fastgate_run::verdict::{CaseStatus, Judged, Why};
use fastgate_run::{CaseId, session::TargetReport};
use serde::Serialize;

/// The lines of a cause shown per case.
const CAUSE_LINES: usize = 6;

/// The characters of one cause line shown, so one huge assertion cannot fill the output.
const LINE_CHARS: usize = 240;

/// The most failures the JSON document lists, and the most other cases one failure names.
pub(crate) const MAX_FAILURES: usize = 100;
const MAX_SAME_CAUSE: usize = 20;

/// What Go prints in capitals when a test changes its state.
const GO_STEPS: [&str; 4] = ["RUN ", "PAUSE ", "CONT ", "NAME "];

/// One failing case as an agent reads it.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub(crate) struct Failure {
    pub target: String,
    pub case: String,
    pub status: CaseStatus,
    pub why: Option<Why>,
    pub duration_ms: Option<f64>,
    /// The number of earlier failed attempts when the runner supplied it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retries: Option<usize>,
    /// `file:line:column` of the panic or assertion, when the output names one.
    pub location: Option<String>,
    /// The first lines of the cause, each cut to a bounded length.
    pub cause: Vec<String>,
    /// Lines or characters of the cause were left out; the log holds them.
    pub cause_cut: bool,
    /// What the case left running, and how long the run waited for that. It is no part of the
    /// cause, because two runs seldom say the same here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_running: Option<Left>,
    /// Other cases in the same target that failed the same way, at most `MAX_SAME_CAUSE`.
    pub same_cause: Vec<String>,
    /// How many other cases failed the same way, more than `same_cause` lists when it is full.
    pub same_cause_count: usize,
    pub rerun: String,
    pub log: String,
}

impl Failure {
    /// What a tool or a stopped worker told of the check `name`, which no case of a test runner says.
    pub(crate) fn told(
        (name, case): (&str, &str),
        location: Option<String>,
        cause: &str,
        rerun: String,
    ) -> Self {
        let said: Vec<&str> = cause
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let (cause, cause_cut) = bounded(&said);
        Self {
            target: name.to_owned(),
            case: case.to_owned(),
            status: CaseStatus::Failed,
            why: None,
            duration_ms: None,
            retries: None,
            location,
            cause,
            cause_cut,
            left_running: None,
            same_cause: Vec::new(),
            same_cause_count: 0,
            rerun,
            log: String::new(),
        }
    }
}

/// Every failing or unjudged case of these targets, with repeated causes collapsed: the same
/// target, place, kind and text. `run` is how the run was started, such as `fastgate run
/// --config .fastgate/fastgate.yaml`, so each rerun reads the same config.
pub(crate) fn collect<'a>(
    targets: &[TargetReport],
    folders: &dyn Fn(&str) -> Folders<'a>,
    run: &str,
) -> Vec<Failure> {
    let mut out: Vec<Failure> = Vec::new();
    for t in targets {
        for c in t.cases.iter().filter(|c| c.status != CaseStatus::Passed) {
            let f = failure(t, c, folders(&t.name), run);
            let same = |o: &&mut Failure| {
                o.target == f.target
                    && !f.cause.is_empty()
                    && o.cause == f.cause
                    && o.location == f.location
                    && o.why == f.why
                    && o.retries == f.retries
                    && o.left_running.is_some() == f.left_running.is_some()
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

fn failure(t: &TargetReport, c: &Judged, folders: Folders<'_>, run: &str) -> Failure {
    let (filterable, log, doctest) = case_location(t, &c.result.id);
    let display = CaseDisplay {
        target: &t.name,
        filterable,
        doctest,
        log,
        folders,
        run,
        part: None,
    };
    display.failure(&c.result, c.status, c.why)
}

struct CaseDisplay<'a> {
    target: &'a str,
    part: Option<&'a str>,
    filterable: bool,
    doctest: bool,
    log: &'a std::path::Path,
    folders: Folders<'a>,
    run: &'a str,
}

impl CaseDisplay<'_> {
    fn failure(
        &self,
        result: &fastgate_run::CaseResult,
        status: CaseStatus,
        why: Option<Why>,
    ) -> Failure {
        let retries = result.retries.filter(|&n| n > 0);
        let (location, cause, cause_cut) = case_cause(result, self.folders, why, retries);
        let id = &result.id.0;
        let case = self
            .part
            .map_or_else(|| id.clone(), |part| format!("{part}::{id}"));
        Failure {
            target: self.target.to_owned(),
            rerun: self.rerun(&case),
            case,
            status,
            why,
            duration_ms: result.duration.map(|d| d.as_secs_f64() * 1000.0),
            retries,
            location,
            cause,
            cause_cut,
            left_running: result.left.clone(),
            same_cause: Vec::new(),
            same_cause_count: 0,
            log: self.log.display().to_string(),
        }
    }

    fn rerun(&self, case: &str) -> String {
        let target = quote(self.target);
        if self.doctest {
            // Stable rustdoc's argument transport cannot pass the exact label to the harness.
            format!("{} --no-fail-fast {target}", self.run)
        } else if self.filterable && !case.contains(fastgate_base::secret::MASK) {
            format!(
                "{} --no-fail-fast {target} --case {}",
                self.run,
                quote(case)
            )
        } else {
            format!("{} {target}", self.run)
        }
    }
}

fn case_cause(
    result: &fastgate_run::CaseResult,
    folders: Folders<'_>,
    why: Option<Why>,
    retries: Option<usize>,
) -> (Option<String>, Vec<String>, bool) {
    let message = result.message.as_deref().unwrap_or_default();
    // A tool with no short message gives its whole text as both.
    let text = match result.output.starts_with(message) {
        true => result.output.clone(),
        false => format!("{message}\n{}", result.output),
    };
    let (panicked, mut lines, mut cut) = cause(&text, why);
    let location = panicked.map(|place| {
        let own = own_place(&text, folders).map(|own| crate::frame::render::location(&own));
        own.unwrap_or_else(|| from_root(&place, folders))
    });
    let location = location.or_else(|| {
        let place = folders.place(&text, result.id.group())?;
        Some(crate::frame::render::location(&place))
    });
    if why == Some(Why::Flaky) {
        let summary = match retries {
            Some(1) => "flaky: passed after 1 retry".into(),
            Some(n) => format!("flaky: passed after {n} retries"),
            None => "flaky: retry count unknown".into(),
        };
        if lines.len() == CAUSE_LINES {
            lines.pop();
            cut = true;
        }
        lines.insert(0, summary);
    }
    (location, lines, cut)
}

pub(crate) fn observed(event: &fastgate_run::driver::CaseEvent<'_>, run: &str) -> Option<Failure> {
    let why = match event.result.reported {
        fastgate_run::Reported::Failed => Why::Failed,
        fastgate_run::Reported::TimedOut => Why::TimedOut,
        _ => return None,
    };
    let display = CaseDisplay {
        target: event.target,
        part: event.part,
        filterable: event.filterable,
        doctest: is_doc(&event.result.id),
        log: event.log,
        folders: event.folders,
        run,
    };
    let mut failure = display.failure(event.result, CaseStatus::Failed, Some(why));
    if why == Why::Failed && event.result.message.is_none() && event.result.output.is_empty() {
        failure.cause = vec!["the runner has yet to report the failure details".to_owned()];
    }
    Some(failure)
}

pub(crate) fn from_document(doc: &serde_json::Value) -> Vec<Failure> {
    super::rows(doc, "failures")
        .filter_map(|row| serde_json::from_value(row.clone()).ok())
        .collect()
}

pub(crate) fn first_reported(doc: &serde_json::Value) -> Option<Failure> {
    doc["failures"]
        .as_array()?
        .iter()
        .filter(|row| row["status"] == CaseStatus::Failed.name())
        .find_map(|row| serde_json::from_value(row.clone()).ok())
}

fn case_location<'a>(t: &'a TargetReport, id: &CaseId) -> (bool, &'a std::path::Path, bool) {
    use fastgate_run::session::PartReport;
    let part = id.0.split_once("::");
    for item in &t.parts {
        if let PartReport::Result {
            name,
            filterable,
            log,
            ..
        } = item
            && let Some((prefix, case)) = part
            && prefix == name.as_str()
        {
            return (*filterable, log, is_doc(&CaseId(case.to_owned())));
        }
    }
    (t.filterable, &t.log, is_doc(id))
}

/// The place and the first lines of the cause. A Rust panic is `panicked at <place>:` and the
/// message after it; anything else is its first lines that say something.
fn cause(text: &str, why: Option<Why>) -> (Option<String>, Vec<String>, bool) {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let panic = lines.iter().position(|l| l.contains("panicked at "));
    let (location, rest): (Option<String>, &[&str]) = match panic {
        Some(i) => {
            let at = lines[i].split("panicked at ").nth(1).unwrap_or_default();
            (Some(at.trim_end_matches(':').to_owned()), &lines[i + 1..])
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
    let said = if panic.is_none() { lead(said) } else { said };
    let (mut cause, mut cut) = bounded(&said);
    let location = location.map(|l| {
        let (l, long) = cut_line(&l);
        cut |= long;
        l
    });
    if cause.is_empty() && why != Some(Why::Flaky) {
        cause.push(
            match why {
                Some(Why::OverBudget) => "it passed, but took longer than its `case-limit`",
                Some(Why::TimedOut) => "stopped at its time cap: three times its `case-limit`",
                Some(Why::NoResult) => "selected, but the runner reported no result for it",
                _ => "it failed with no output",
            }
            .to_owned(),
        );
    }
    (location, cause, cut)
}

/// The project's own place behind a panic. A library can panic in its own file for what its caller
/// did, and then another panic, a frame of the backtrace or the line insta gives its assertion
/// names the caller. `None` when nothing does.
fn own_place(text: &str, folders: Folders<'_>) -> Option<fastgate_diag::Location> {
    let place = |named: Vec<&str>| folders.place(&named.join("\n"), None);
    let panics = text
        .lines()
        .filter_map(|line| line.split_once("panicked at "));
    let trace = text
        .lines()
        .skip_while(|line| line.trim() != "stack backtrace:");
    let frames = trace.filter_map(|line| line.trim_start().strip_prefix("at "));
    let sources = text
        .lines()
        .filter_map(|line| line.strip_prefix("Source: "));
    place(panics.map(|(_, place)| place).collect())
        .or_else(|| place(frames.collect()))
        .or_else(|| place(sources.collect()))
}

/// A panic's `file:line:column` with the file as a path from the project's root.
fn from_root(place: &str, folders: Folders<'_>) -> String {
    let Some((at, _)) = place.match_indices(':').rev().nth(1) else {
        return place.to_owned();
    };
    let file = folders.from_root(std::path::Path::new(&place[..at]));
    format!("{}{}", file.display(), &place[at..])
}

/// The first `CAUSE_LINES` lines, each cut at `LINE_CHARS` characters, and whether anything was
/// left out.
pub(crate) fn bounded(said: &[&str]) -> (Vec<String>, bool) {
    let mut cut = said.len() > CAUSE_LINES;
    let lines = said
        .iter()
        .take(CAUSE_LINES)
        .map(|l| {
            let (l, long) = cut_line(l);
            cut |= long;
            l
        })
        .collect();
    (lines, cut)
}

/// `line` cut at `LINE_CHARS` characters, and whether it was.
fn cut_line(line: &str) -> (String, bool) {
    match line.char_indices().nth(LINE_CHARS) {
        Some((at, _)) => (format!("{}…", &line[..at]), true),
        None => (line.to_owned(), false),
    }
}

/// The line after a panic's message: the backtrace hint or the backtrace itself.
fn ends_panic(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("note: run with `RUST_BACKTRACE") || l.starts_with("stack backtrace:")
}

/// Routine framing around the output of a Rust, Go or Jest test.
fn is_harness_noise(line: &str) -> bool {
    let l = line.trim();
    l.starts_with("running ")
        || l.starts_with("test result:")
        // A test that ended its process leaves this line without its outcome.
        || l.starts_with("test ") && ["... FAILED", "... ok", " ..."].iter().any(|end| l.ends_with(end))
        || l == "failures:"
        || l.starts_with("---- ")
        || l == "● Test suite failed to run"
        || l.starts_with("=== ") && GO_STEPS.iter().any(|step| l[4..].starts_with(step))
        || line.starts_with("--- FAIL: ")
        || l.starts_with("thread '") && l.contains("panicked at")
}

/// The failures as text, at most `max` lines as a terminal shows them, and whether some were cut.
/// A failure is shown whole or not at all, so its rerun line is never cut off. When some are left
/// out, the last line says how many and where they are, and still fits within `max`. A case ID or
/// a path that holds a line break counts as every line it makes.
pub(crate) fn text(failures: &[Failure], max: usize) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut shown = 0;
    for f in failures {
        let block = physical(block(f));
        let last = shown + 1 == failures.len();
        // Room is kept for the line that says what was left out, unless this is the last.
        let room = if last { max } else { max.saturating_sub(1) };
        if lines.len() + block.len() > room {
            break;
        }
        truncated |= f.cause_cut;
        lines.extend(block);
        shown += 1;
    }
    if shown < failures.len() {
        truncated = true;
        if lines.len() < max {
            let path = failures[shown]
                .log
                .replace('\r', "\\r")
                .replace('\n', "\\n");
            lines.push(format!(
                "… {} failure(s) not shown; `--json` lists them, and {path} holds the first",
                failures.len() - shown,
            ));
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    (out, truncated)
}

/// `lines` split at every line break inside them, so each is one line on a terminal.
fn physical(lines: Vec<String>) -> Vec<String> {
    lines
        .iter()
        .flat_map(|l| l.split('\n').map(str::to_owned))
        .collect()
}

/// One failure's lines.
fn block(f: &Failure) -> Vec<String> {
    let time = f
        .duration_ms
        .map(|ms| format!(", {:.2}s", ms / 1000.0))
        .unwrap_or_default();
    let why = f.why.map(|w| format!("{w:?}").to_lowercase());
    let why = why.map(|why| {
        why.replace("overbudget", "over budget")
            .replace("timedout", "timed out")
            .replace("noresult", "no result")
            .replace("notime", "no time")
    });
    let why = why.map(|why| format!(" ({why}{time})")).unwrap_or_default();
    let mut lines = vec![format!("FAIL {} {}{why}", f.target, f.case)];
    if let Some(retries) = f.retries
        && f.why != Some(Why::Flaky)
    {
        lines.push(format!("  retries: {retries}"));
    }
    if let Some(at) = &f.location {
        lines.push(format!("  at {at}"));
    }
    lines.extend(f.cause.iter().map(|l| format!("  {l}")));
    if f.cause_cut && !f.log.is_empty() {
        lines.push(format!("  … the rest is in {}", f.log));
    }
    lines.extend(
        f.left_running
            .as_ref()
            .map(|left| format!("  {}", left.said("the case"))),
    );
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
mod tests;
