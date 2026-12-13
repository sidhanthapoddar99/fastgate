//! Bun: its own JUnit file names the cases. That file says nothing of a second try or of an error
//! outside the cases, so those are read from what Bun prints.

use super::Start;
use super::report::Results;
use fastgate_run::case::junit;
use fastgate_run::process::Ended;
use fastgate_run::{CaseResult, Reported};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

const OUTSIDE: &str = "# Unhandled error between tests";

pub(super) fn run(
    start: &Start<'_>,
    isolate: bool,
    results: &mut Results<'_>,
) -> fastgate_diag::Result<Ended> {
    let Start { ctx, .. } = start;
    let report = start.folder.join("junit.xml");
    let mut ours = vec![
        "--reporter=junit".to_owned(),
        format!("--reporter-outfile={}", report.display()),
        format!("--parallel={}", start.width),
    ];
    ours.extend((!isolate).then(|| "--no-isolate".to_owned()));
    let own = start.executable().unwrap_or_else(|| "bun".to_owned());
    let mut printed = Printed::default();
    let mut header = None;
    let ended = ctx.launcher.run_observed(
        &start.argv(&[own, "test".to_owned()], ours),
        &environment(),
        ctx.target_cap(),
        &mut |line| {
            if header.is_none() && line.starts_with("bun test v") {
                header = Some(line.to_owned());
            }
            true
        },
        &mut |line| printed.line(line),
    )?;
    if let Some(header) = header {
        told_by(&header, results);
    }
    let retired = ctx.launcher.freeze().map(drop);
    let rows = retired
        .map_err(|fault| fault.cause)
        .and_then(|()| rows(&report));
    take(start, rows, printed, &ended, results);
    Ok(ended)
}

fn environment() -> [(String, String); 2] {
    [
        // A missing snapshot fails, and none is written. Bun has no flag for it.
        ("CI".to_owned(), "true".to_owned()),
        // Bun prints no passed case to an agent, and only that line tells of a second try.
        ("AGENT".to_owned(), "0".to_owned()),
    ]
}

/// Reads Bun's first line: its version, and whether it spread the files, which it then names.
fn told_by(header: &str, results: &mut Results<'_>) {
    let version = header.split_whitespace().nth(2).unwrap_or_default();
    results.tool = Some(format!("bun {}", version.trim_start_matches('v')));
    // Bun takes any flag it does not know without a word.
    if !header.ends_with("PARALLEL") {
        results.warning = Some(
            "this Bun has no `--parallel`, so `threads` and `isolate` do nothing: its files ran \
             one after another and shared their globals"
                .to_owned(),
        );
    }
}

fn take(
    start: &Start<'_>,
    rows: Result<Vec<CaseResult>, String>,
    printed: Printed,
    ended: &Ended,
    results: &mut Results<'_>,
) {
    match rows {
        Ok(mut rows) => {
            printed.count_tries(&mut rows);
            in_project(start.ctx.root, start.cwd, &mut rows);
            rows.into_iter().for_each(|row| results.case(row));
        }
        // Bun writes no file when every test file failed to load.
        Err(_) if !ended.killed && ended.exit == Some(1) && !printed.errors.is_empty() => {}
        Err(why) => results.fault = Some(why),
    }
    if ended.exit != Some(0) {
        results.errors = printed.errors;
    }
}

/// Each case by its file, as Bun names it, with two of one name told apart by `#2`.
fn rows(report: &Path) -> Result<Vec<CaseResult>, String> {
    let text = std::fs::read_to_string(report)
        .map_err(|e| format!("Bun ended without its JUnit file: {e}"))?;
    junit::parse_by_suite(&text)
}

/// Puts the folder Bun started in before each file, and numbers the cases that share a name.
fn in_project(root: &Path, cwd: &Path, rows: &mut [CaseResult]) {
    let prefix = cwd
        .strip_prefix(root)
        .ok()
        .and_then(fastgate_base::path::slashes);
    let prefix = prefix.filter(|prefix| !prefix.is_empty());
    let mut seen = BTreeMap::<String, usize>::new();
    for row in rows {
        if let Some(prefix) = &prefix {
            row.id.0 = format!("{prefix}/{}", row.id.0);
        }
        let count = seen.entry(row.id.0.clone()).or_default();
        *count += 1;
        if *count > 1 {
            row.id.0.push_str(&format!("#{count}"));
        }
    }
}

/// What Bun printed of its files, its passed cases and the errors between them.
#[derive(Default)]
struct Printed {
    lines: Vec<Line>,
    errors: Vec<String>,
}

enum Line {
    /// Perhaps the name of the file whose cases follow.
    File(String),
    Passed {
        name: String,
        tries: usize,
    },
}

impl Printed {
    fn line(&mut self, line: &str) {
        if line == OUTSIDE {
            self.errors.push(String::new());
        } else if line.starts_with("error: ")
            && let Some(error) = self.errors.last_mut()
            && error.is_empty()
        {
            error.push_str(line);
        } else if let Some(case) = line.strip_prefix("(pass) ") {
            self.lines.push(passed(case));
        } else if let Some(file) = line.strip_suffix(':') {
            self.lines.push(Line::File(file.to_owned()));
        }
    }

    /// Gives each passed case its number of retries. Unless Bun printed exactly the passed cases
    /// of its report, nothing proves that the others ran once, so they keep no number and their
    /// pass stands for this run alone.
    fn count_tries(&self, rows: &mut [CaseResult]) {
        let files: BTreeSet<_> = rows.iter().filter_map(|row| row.id.group()).collect();
        let (mut tries, mut file) = (BTreeMap::<_, VecDeque<_>>::new(), "");
        for line in &self.lines {
            match line {
                Line::File(name) if files.contains(name.as_str()) => file = name,
                Line::File(_) => {}
                Line::Passed { name, tries: count } => {
                    let id = format!("{file} {name}");
                    tries.entry(id).or_default().push_back(*count);
                }
            }
        }
        let mut whole = true;
        for row in rows
            .iter_mut()
            .filter(|row| row.reported == Reported::Passed)
        {
            let count = tries.get_mut(&row.id.0).and_then(VecDeque::pop_front);
            whole &= count.is_some();
            row.retries = count.map(|count| count - 1);
            row.earlier = vec![None; row.retries.unwrap_or(0)];
        }
        if !whole || tries.values().any(|left| !left.is_empty()) {
            for row in rows.iter_mut().filter(|row| row.retries == Some(0)) {
                row.retries = None;
            }
        }
    }
}

/// `name (attempt 3) [1.20ms]`, where the last two parts can be missing.
fn passed(line: &str) -> Line {
    let timed = line
        .rsplit_once(" [")
        .filter(|(_, time)| time.ends_with("s]"));
    let case = timed.map_or(line, |(case, _)| case);
    let tried = case.strip_suffix(')').and_then(|case| {
        let (name, tries) = case.rsplit_once(" (attempt ")?;
        Some((name, tries.parse().ok().filter(|tries| *tries > 0)?))
    });
    let (name, tries) = tried.unwrap_or((case, 1));
    Line::Passed {
        name: name.to_owned(),
        tries,
    }
}

#[cfg(test)]
mod tests;
