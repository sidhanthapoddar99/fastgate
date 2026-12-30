//! Checks a change with Betterleaks. A report can identify a finding without the matched text.

mod answer;
mod change;
mod coverage;
pub mod kept;
mod place;
mod scan;
mod tool;
mod whole;

use fastgate_workspace::config::{Level, Secrets, Sure};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub enum Base<'a> {
    /// The configured landing branch, or the remote's default.
    Landing(Option<&'a str>),
    Named(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Passed,
    Red,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub verdict: Verdict,
    pub level: Level,
    pub sure: Sure,
    pub base: Option<String>,
    pub tool: Option<String>,
    pub findings: Vec<Finding>,
    pub less_sure: Vec<Finding>,
    pub accepted: Vec<Accepted>,
    pub excluded: usize,
    pub binary: Vec<String>,
    pub large: Vec<String>,
    /// All names sent for a second look when its byte count still fell short.
    pub left_out: Vec<String>,
    /// Changed credential files known only by name. Their contents were never read.
    pub closed: Vec<String>,
    pub unknown: Option<Unknown>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub what: String,
    pub path: String,
    pub line: Option<u32>,
    pub sure: Sure,
    pub fingerprint: Option<String>,
    pub place: Place,
}

/// Ends `what` when the tool was sure of a match that holds no whole key.
pub const NO_KEY: &str = " (no whole key in it)";

/// Where others could read the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "in", rename_all = "kebab-case")]
pub enum Place {
    Files,
    /// The oldest commit that introduced it. When gone it remains only in history.
    Commit {
        id: String,
        pushed: bool,
        gone: bool,
    },
    /// The line counts from the beginning of the message and the path is empty.
    Message {
        id: String,
        pushed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    pub finding: Finding,
    pub reason: String,
    pub until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unknown {
    pub why: String,
    pub way_out: String,
}

/// A check that could not finish gives an unknown answer.
pub fn check(root: &Path, rules: &Secrets, base: Base<'_>) -> Report {
    let path = std::env::var_os("PATH").unwrap_or_default();
    run(root, rules, base, &path, tool::LIMIT)
}

fn run(root: &Path, rules: &Secrets, base: Base<'_>, path: &OsStr, limit: Duration) -> Report {
    let mut report = Report {
        verdict: Verdict::Unknown,
        level: rules.level,
        sure: rules.sure,
        base: None,
        tool: None,
        findings: Vec::new(),
        less_sure: Vec::new(),
        accepted: Vec::new(),
        excluded: 0,
        binary: Vec::new(),
        large: Vec::new(),
        left_out: Vec::new(),
        closed: Vec::new(),
        unknown: None,
    };
    if let Err(unknown) = scan::check(root, rules, base, path, limit, &mut report) {
        report.unknown = Some(unknown);
    }
    for paths in [&mut report.binary, &mut report.large, &mut report.left_out] {
        for path in &mut *paths {
            *path = clean(std::mem::take(path));
        }
        paths.sort_unstable();
        paths.dedup();
    }
    report.verdict = answer::verdict(&report);
    report
}

impl Report {
    /// The tool answered, so an earlier gap still holds beside this one.
    fn also(&mut self, mut unknown: Unknown) {
        if let Some(earlier) = self.unknown.take() {
            unknown.why = format!("{} {}", earlier.why, unknown.why);
            unknown.way_out = format!("{} {}", earlier.way_out, unknown.way_out);
        }
        self.unknown = Some(unknown);
    }
}

impl Unknown {
    fn git() -> Self {
        Self {
            why: "Git could not read the whole change.".into(),
            way_out: "Check the checkout and its history, then try again.".into(),
        }
    }
}

fn clean(text: String) -> String {
    if !fastgate_base::plain::needs_cleaning(&text) {
        return text;
    }
    let mut line = String::new();
    fastgate_base::plain::line(&text, &mut line);
    line
}
