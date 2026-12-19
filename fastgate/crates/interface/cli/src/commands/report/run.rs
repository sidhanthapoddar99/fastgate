//! The run part of a report: only what fastgate itself says about the run, read field by field
//! from its saved report. A test's output, a failure's message, the verdict's reason and a gate's
//! saved text stay out, because they hold whatever the tests read and printed.

use serde_json::Value;
use std::fmt::Write;

/// How much of a diagnostic's first line goes in.
const CAUSE: usize = 300;

/// The run's kind, verdict, counts, each target's state and reuse reason, and fastgate's
/// diagnostics.
pub(super) fn text(report: &Value) -> String {
    let mut text = String::new();
    let field = |key: &str| report[key].as_str().unwrap_or("unknown").to_owned();
    let _ = writeln!(text, "command: {}", field("command"));
    let _ = writeln!(text, "run: {}", field("run_id"));
    let verdict = &report["verdict"];
    let state = verdict["state"]
        .as_str()
        .or(verdict.as_str())
        .unwrap_or("unknown");
    let _ = writeln!(text, "verdict: {state}");
    if let Some(counts) = counts(&verdict["targets"], TARGET_COUNTS) {
        let _ = writeln!(text, "targets: {counts}");
    }
    if let Some(ms) = verdict["elapsed_ms"].as_u64() {
        let _ = writeln!(text, "elapsed: {ms} ms");
    }
    targets(report, &mut text);
    left_out(report, &mut text);
    diagnostics(report, &mut text);
    text
}

const TARGET_COUNTS: &[(&str, &str)] = &[
    ("selected", "selected"),
    ("passed", "passed"),
    ("failed", "failed"),
    ("not_run", "not run"),
    ("no_tests", "without tests"),
    ("reused", "reused"),
];

const CASE_COUNTS: &[(&str, &str)] = &[
    ("selected", "selected"),
    ("passed", "passed"),
    ("failed", "failed"),
    ("not_run", "not run"),
    ("unjudged", "unjudged"),
    ("skipped", "skipped"),
];

/// The named counts that are numbers, in their order, or nothing when none is.
fn counts(value: &Value, names: &[(&str, &str)]) -> Option<String> {
    let parts: Vec<String> = names
        .iter()
        .filter_map(|(key, word)| Some(format!("{} {word}", value[*key].as_u64()?)))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn targets(report: &Value, text: &mut String) {
    let Some(targets) = report["targets"].as_array().filter(|t| !t.is_empty()) else {
        return;
    };
    text.push_str("each target:\n");
    for target in targets {
        let name = target["name"].as_str().unwrap_or("?");
        let status = target["status"].as_str().unwrap_or("unknown");
        let _ = write!(text, "  {name}: {status}");
        if let Some(cases) = counts(&target["cases"], CASE_COUNTS) {
            let _ = write!(text, " · cases {cases}");
        }
        if let Some(state) = target["cache"]["state"].as_str() {
            let why = target["cache"]["why"].as_str().map(first_line);
            let _ = write!(text, " · cache {state}");
            if let Some(why) = why {
                let _ = write!(text, ": {why}");
            }
        }
        if let Some(message) = crate::runview::cache::preparation(&target["cache"]) {
            let _ = write!(text, " · {}", first_line(&message));
        }
        text.push('\n');
    }
}

fn left_out(report: &Value, text: &mut String) {
    let Some(left) = report["left_out"].as_array().filter(|l| !l.is_empty()) else {
        return;
    };
    text.push_str("left out:\n");
    for entry in left {
        let target = entry["target"].as_str().unwrap_or("?");
        let why = entry["why"].as_str().map_or("", first_line);
        let _ = writeln!(text, "  {target}: {why}");
    }
}

/// Each diagnostic's code, severity and the first line of its cause: fastgate's own sentence. A
/// tool's words follow on later lines or in `tool_error`, so they stay out.
fn diagnostics(report: &Value, text: &mut String) {
    let Some(diagnostics) = report["diagnostics"].as_array().filter(|d| !d.is_empty()) else {
        return;
    };
    text.push_str("diagnostics:\n");
    for d in diagnostics {
        let code = d["code"].as_str().unwrap_or("?");
        let severity = d["severity"].as_str().unwrap_or("?");
        let cause = d["cause"].as_str().map_or("", first_line);
        let _ = writeln!(text, "  {code} {severity}: {cause}");
    }
}

/// The first line, cut at a character to at most [`CAUSE`] bytes.
pub(super) fn first_line(text: &str) -> &str {
    let line = text.lines().next().unwrap_or("");
    let mut end = line.len().min(CAUSE);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}
