//! The command and the gate use the same counts and exit decision.

use super::{EMPTY, level_word, plain};
use crate::commands::load_args;
use crate::frame::spec::{Failure, Outcome};
use crate::frame::{folder, render, usage_error::quote};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, Severity, codes::cli};
use fastgate_slop::project_rules::{self, Report};
use fastgate_workspace::config::{InspectLevel, Loaded};
use fastgate_workspace::git::Repo;
use serde::Serialize;
use std::fmt::Write;
use std::path::Path;

#[derive(Serialize)]
struct Summary {
    rules: usize,
    places: usize,
    broken: usize,
    failed: usize,
    unchecked: usize,
    blocking: usize,
}

impl Summary {
    fn new(report: &Report) -> Self {
        let findings = report.findings.iter();
        Self {
            rules: report.counts.len(),
            places: report.counts.iter().map(|row| row.places).sum(),
            broken: report.findings.len(),
            failed: findings.filter(|f| f.level == InspectLevel::Fail).count(),
            unchecked: report.unread.len(),
            blocking: report.unread.iter().filter(|gap| gap.blocking).count(),
        }
    }

    fn line(&self) -> String {
        if self.rules == 0 {
            return EMPTY.to_owned();
        }
        let rules = count(self.rules, "rule");
        let places = count(self.places, "place");
        let mut line = format!("rules: {rules}, {places}, {} broken", self.broken);
        if self.broken > self.failed {
            let _ = write!(line, " ({})", count(self.broken - self.failed, "hint"));
        }
        if self.unchecked > 0 {
            let _ = write!(line, ", {} not checked", self.unchecked);
        }
        line
    }

    fn outcome(&self, next: &str) -> Outcome {
        let mut out = Outcome::new();
        if self.failed > 0 {
            let why = format!("review {} marked as failed", count(self.failed, "finding"));
            out = out.diagnostic(Diagnostic::error(&cli::INSPECT_FAILED, why).next(next));
        }
        if self.blocking > 0 {
            let why = format!("could not complete {}", count(self.blocking, "check"));
            let mut gap = Diagnostic::error(&cli::INSPECT_INCOMPLETE, why).next(next);
            if self.failed > 0 {
                gap.severity = Severity::Warning; // A known failure takes precedence.
            }
            out = out.diagnostic(gap);
        }
        out
    }

    fn document(self, report: Report, next: &str) -> Outcome {
        self.outcome(next)
            .field("summary", self)
            .field("counts", report.counts)
            .field("findings", report.findings)
            .field("unread", report.unread)
    }
}

fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub(super) fn show(report: Report, args: &ArgMatches, json: bool) -> Outcome {
    let summary = Summary::new(&report);
    let next = rerun(args, json, None);
    if json {
        return summary.document(report, &next);
    }
    let mut out = coverage(&report);
    for finding in report.findings {
        let at = render::location(&finding.at);
        let level = level_word(finding.level);
        let _ = writeln!(out, "{at}  {} [{level}]  {}", finding.rule, finding.says);
        if !finding.way_out.is_empty() {
            let _ = writeln!(out, "  {}", finding.way_out);
        }
    }
    for gap in report.unread {
        let _ = writeln!(
            out,
            "{}  {} [not checked]  {}",
            gap.file, gap.rule, gap.reason
        );
    }
    let _ = writeln!(out, "{}", summary.line());
    summary.outcome(&next).text(plain(&out))
}

fn coverage(report: &Report) -> String {
    let mut out = String::new();
    for row in &report.counts {
        let places = count(row.places, "place");
        let _ = write!(out, "{}: {places}, {} broken", row.rule, row.broken);
        if row.excepted > 0 {
            let _ = write!(out, ", {} excepted", row.excepted);
        }
        out.push('\n');
        if let Some(name) = &row.filename
            && row.missed > 0
        {
            let folders = row.folders.join(", ");
            let _ = write!(
                out,
                "  not looked at: {} other {name}, in {folders}",
                row.missed
            );
            if row.missed > row.folders.len() {
                let _ = write!(out, " and {} more", row.missed - row.folders.len());
            }
            out.push('\n');
        }
    }
    out
}

pub(in crate::commands) fn judge(args: &ArgMatches, loaded: &Loaded, repo: &Repo) -> Outcome {
    let dir = args.get_one::<String>("git").map(|_| loaded.root.as_path());
    let next = rerun(args, false, dir);
    let checked = project_rules::check(repo, &loaded.config.project_rules);
    let (outcome, mut line, details) = match checked {
        Ok(report) => {
            let summary = Summary::new(&report);
            let missed: usize = report.counts.iter().map(|row| row.missed).sum();
            let mut line = summary.line();
            if missed > 0 {
                let _ = write!(line, ", {missed} outside the patterns");
            }
            let details = summary.broken + summary.unchecked + missed > 0;
            (summary.document(report, &next), line, details)
        }
        Err(errors) => {
            let errors = Failure(errors).diagnostics();
            let cause = crate::runview::verdict::single_line(&errors[0].cause);
            let out = Outcome::new().diagnostics(errors);
            (out, format!("rules: not checked, {cause}"), true)
        }
    };
    if details {
        let _ = write!(line, " · {}", folder::command(&next));
    }
    outcome.text(plain(&line.replace(['\n', '\r'], " ")))
}

fn rerun(args: &ArgMatches, json: bool, dir: Option<&Path>) -> String {
    let mut cmd = match dir {
        Some(dir) => format!("fastgate --dir {} inspect", quote(&dir.to_string_lossy())),
        None => "fastgate inspect".to_owned(),
    };
    for [flag, value] in load_args::given(args).as_chunks::<2>().0 {
        if flag != "--set" {
            let _ = write!(
                cmd,
                " {} {}",
                flag.display(),
                quote(&value.to_string_lossy())
            );
        }
    }
    if json {
        cmd.push_str(" --json");
    }
    cmd
}
