//! `oxfmt --check`, which has no JSON report. On stdout it names each file it would change, then
//! counts the files it checked:
//!
//! ```text
//! Checking formatting...
//!
//! src/bad.ts (0ms)
//!
//! Format issues found in above 1 files. Run without `--check` to fix.
//! Finished in 0ms on 3 files using 4 threads.
//! ```
//!
//! A file it cannot parse is an error block on stderr, and it exits 2 with no count:
//!
//! ```text
//!   x Unexpected token
//!    ,-[src/broken.ts:2:1]
//!  2 | const = ;
//!    `----
//! Error occurred when checking code style in the above files.
//! ```
//!
//! When ignore rules exclude every file it was given, it says so and exits 2 with nothing checked.
//! Every line of both outputs must be one of these kinds, and every error block must name its
//! place, or the report is unreadable.

use crate::parse::Report;
use crate::tool::Exit;
use fastgate_diag::findings::finding::{Finding, Fix, Level, Place};
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::Mode;

const HEADER: &str = "Checking formatting...";
const ALL_GOOD: &str = "All matched files use the correct format.";
const NO_CONFIG: &str =
    "No config found, using defaults. Please add a config file or try `oxfmt --init` if needed.";
const NO_TARGET: &str =
    "Expected at least one target file. All matched files may have been excluded by ignore rules.";
const BROKEN_TRAILER: &str = "Error occurred when checking code style in the above files.";

enum Stderr {
    Empty,
    NoTarget,
    Broken(Vec<Finding>),
}

pub(super) fn read(
    mode: Mode,
    exit: Exit,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Result<Report, String> {
    let mut lines = out.stdout.lines().filter(|line| !line.is_empty());
    if mode == Mode::Check && lines.next() != Some(HEADER) {
        return Err("missing check header".into());
    }
    let errors = errors(&out.stderr, place)?;
    let lines: Vec<_> = lines.collect();
    match (exit, code, errors) {
        (Exit::Findings, 2, Stderr::NoTarget) if lines.is_empty() => {
            Ok(report(Vec::new(), Some(0)))
        }
        (Exit::Findings, 2, Stderr::Broken(broken)) => {
            let mut found = changed(&lines, place)?;
            found.extend(broken);
            Ok(report(found, None))
        }
        (Exit::Clean, 0, Stderr::Empty) | (Exit::Findings, 1, Stderr::Empty) => {
            finished(mode, exit, &lines, place)
        }
        _ => Err("the formatter's exit and streams disagree".into()),
    }
}

fn report(findings: Vec<Finding>, checked: Option<usize>) -> Report {
    Report {
        findings,
        checked,
        ..Report::default()
    }
}

fn finished(mode: Mode, exit: Exit, lines: &[&str], place: Place<'_>) -> Result<Report, String> {
    let (&summary, lines) = lines.split_last().ok_or("missing file count")?;
    let checked = finished_count(summary).ok_or("invalid file count")?;
    let found = match (mode, exit, lines) {
        (Mode::Check, Exit::Clean, [ALL_GOOD]) | (Mode::Fix | Mode::FixUnsafe, Exit::Clean, []) => {
            Vec::new()
        }
        (Mode::Check, Exit::Findings, [items @ .., summary]) => {
            let found = changed(items, place)?;
            if found.is_empty()
                || found.len() > checked
                || issue_count(summary) != Some(found.len())
            {
                return Err("the number of format issues disagrees with the report".into());
            }
            found
        }
        _ => return Err("unexpected formatter summary".into()),
    };
    Ok(report(found, Some(checked)))
}

fn issue_count(line: &str) -> Option<usize> {
    line.strip_prefix("Format issues found in above ")?
        .strip_suffix(" files. Run without `--check` to fix.")?
        .parse()
        .ok()
}

fn finished_count(line: &str) -> Option<usize> {
    let (ms, rest) = line.strip_prefix("Finished in ")?.split_once("ms on ")?;
    let (count, threads) = rest
        .strip_suffix(" threads.")?
        .split_once(" files using ")?;
    if ms.parse::<u64>().is_err() || threads.parse::<usize>().ok()? == 0 {
        return None;
    }
    count.parse().ok().filter(|&n| n > 0)
}

fn changed(lines: &[&str], place: Place<'_>) -> Result<Vec<Finding>, String> {
    let mut seen = std::collections::BTreeSet::new();
    lines
        .iter()
        .map(|line| {
            let (path, time) = line.rsplit_once(" (").ok_or("invalid formatting finding")?;
            let ms = time
                .strip_suffix("ms)")
                .ok_or("invalid time in formatting finding")?;
            if path.is_empty() || ms.parse::<u64>().is_err() {
                return Err("invalid formatting finding".into());
            }

            let found = unformatted(path, place);
            if !seen.insert(found.file.clone()) {
                return Err("the formatter listed a file more than once".into());
            }
            Ok(found)
        })
        .collect()
}

fn errors(stderr: &str, place: Place<'_>) -> Result<Stderr, String> {
    let mut lines = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .peekable();
    if lines.peek() == Some(&NO_CONFIG) {
        lines.next();
    }
    match lines.peek().copied() {
        None => return Ok(Stderr::Empty),
        Some(NO_TARGET) => {
            lines.next();
            return if lines.next().is_none() {
                Ok(Stderr::NoTarget)
            } else {
                Err("unexpected text after the no-target report".into())
            };
        }
        _ => {}
    }
    let mut broken = Vec::new();
    while let Some(line) = lines.next() {
        if line == BROKEN_TRAILER && !broken.is_empty() && lines.peek().is_none() {
            return Ok(Stderr::Broken(broken));
        }
        broken.push(error_block(line, &mut lines, place)?);
    }
    Err("missing formatter error summary".into())
}

fn error_block<'a>(
    start: &'a str,
    lines: &mut impl Iterator<Item = &'a str>,
    place: Place<'_>,
) -> Result<Finding, String> {
    let message = start
        .strip_prefix("x ")
        .or_else(|| start.strip_prefix("× "))
        .ok_or("unexpected formatter stderr line")?;
    let at = lines
        .next()
        .and_then(|line| line.strip_prefix(",-["))
        .and_then(|p| p.strip_suffix(']'))
        .ok_or("a formatter error has no location")?;
    for line in lines {
        if line == "`----" {
            return placed(message, at, place)
                .ok_or_else(|| "invalid formatter error location".into());
        }
        if !snippet(line) {
            return Err("unexpected text in a formatter error".into());
        }
    }
    Err("unterminated formatter error".into())
}

fn snippet(line: &str) -> bool {
    if let Some(mark) = line.strip_prefix(':') {
        let mark = mark.trim_start();
        return mark.starts_with("help: ") || mark.chars().all(|c| " ^|+-".contains(c));
    }
    line.split_once(" |")
        .is_some_and(|(row, _)| row.parse::<u32>().is_ok())
}

fn unformatted(path: &str, place: Place<'_>) -> Finding {
    Finding {
        file: Some(place.file(path)),
        rule: Some("format".to_owned()),
        fix: Fix::Safe,
        ..Finding::new(Level::Error, "the formatter would change this file")
    }
}

/// A finding at `path:line:column`.
fn placed(message: &str, at: &str, place: Place<'_>) -> Option<Finding> {
    let mut parts = at.rsplitn(3, ':');
    let column = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    let path = parts.next().filter(|p| !p.is_empty())?;
    if column == 0 || line == 0 {
        return None;
    }
    Some(Finding {
        file: Some(place.file(path)),
        line: Some(line),
        column: Some(column),
        rule: Some("parse".to_owned()),
        fix: Fix::None,
        ..Finding::new(Level::Error, message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::report_tests::read as check;
    use fastgate_workspace::check::Tool;
    use std::path::Path;

    fn place() -> Place<'static> {
        Place {
            root: Path::new("/p"),
            cwd: Path::new("/p"),
        }
    }

    fn out(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            code: Some(code),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        }
    }

    fn fixture(name: &str) -> &'static str {
        match name {
            "clean" => include_str!("../../../../tests/fixtures/oxfmt-0.80.0-check-clean.txt"),
            "issues" => include_str!("../../../../tests/fixtures/oxfmt-0.80.0-check-issues.txt"),
            _ => include_str!("../../../../tests/fixtures/oxfmt-0.80.0-parse-error.txt"),
        }
    }

    #[test]
    fn reads_oxfmt_0_80_check() {
        let clean = check(
            Tool::Oxfmt,
            Mode::Check,
            &out(0, fixture("clean"), ""),
            place(),
        )
        .expect("clean");
        assert_eq!((clean.findings.len(), clean.checked), (0, Some(1)));
        let r = check(
            Tool::Oxfmt,
            Mode::Check,
            &out(1, fixture("issues"), ""),
            place(),
        )
        .expect("issues");
        let files: Vec<_> = r
            .findings
            .iter()
            .filter_map(|f| f.file.as_deref())
            .collect();
        assert_eq!(files, ["src/a.ts", "src/b.ts"]);
        assert_eq!(r.checked, Some(3));
    }

    #[test]
    fn reads_a_parse_error_and_the_all_ignored_case() {
        let stdout = "Checking formatting...\n\nsrc/a.ts (0ms)\n";
        let r = check(
            Tool::Oxfmt,
            Mode::Check,
            &out(2, stdout, fixture("parse")),
            place(),
        )
        .expect("read");
        assert_eq!(r.findings.len(), 2);
        assert_eq!(r.findings[1].file.as_deref(), Some("bad.ts"));
        assert_eq!(
            (r.findings[1].line, r.findings[1].column),
            (Some(1), Some(7))
        );
        assert_eq!(r.findings[1].message, "Unexpected token");
        assert_eq!(r.checked, None, "a run with a parse error counts nothing");
        let ignored = out(
            2,
            "Checking formatting...\n\n",
            "Expected at least one target file. All matched files may have been excluded by ignore rules.\n",
        );
        assert_eq!(
            check(Tool::Oxfmt, Mode::Check, &ignored, place())
                .expect("ignored")
                .checked,
            Some(0)
        );
    }

    #[test]
    fn output_that_does_not_explain_the_exit_is_unreadable() {
        assert!(check(Tool::Oxfmt, Mode::Check, &out(1, "", ""), place()).is_err());
        assert!(check(Tool::Oxfmt, Mode::Check, &out(2, "", "panic"), place()).is_err());
        assert!(
            check(
                Tool::Oxfmt,
                Mode::Check,
                &out(0, "src/a.ts (0ms)\n", ""),
                place()
            )
            .is_err()
        );
        assert!(
            check(
                Tool::Oxfmt,
                Mode::Check,
                &out(0, "Checking formatting...\n", ""),
                place()
            )
            .is_err(),
            "no count"
        );
        let wrong_count = "src/a.ts (0ms)\nFormat issues found in above 2 files. Run without `--check` to fix.\nFinished in 0ms on 3 files using 1 threads.\n";
        assert!(check(Tool::Oxfmt, Mode::Check, &out(1, wrong_count, ""), place()).is_err());
        assert!(
            check(
                Tool::Oxfmt,
                Mode::Fix,
                &out(0, "Finished in 3ms on 1 files using 1 threads.", ""),
                place()
            )
            .is_ok()
        );
    }
}
