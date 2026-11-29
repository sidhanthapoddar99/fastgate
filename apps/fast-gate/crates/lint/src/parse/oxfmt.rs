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

use super::{Output, Report};
use crate::finding::{Finding, Fix, Level, Place};
use crate::tool::Mode;

const HEADER: &str = "Checking formatting...";
const ALL_GOOD: &str = "All matched files use the correct format.";
const NO_CONFIG: &str = "No config found, using defaults.";
const NO_TARGET: &str = "Expected at least one target file.";
const BROKEN_TRAILER: &str = "Error occurred when checking code style in the above files.";

/// What stdout said.
#[derive(Default)]
struct Listing {
    listed: Vec<String>,
    issues: Option<usize>,
    all_good: bool,
    checked: Option<usize>,
}

/// What stderr said.
#[derive(Default)]
struct Errors {
    broken: Vec<Finding>,
    no_target: bool,
}

pub(super) fn read(
    mode: Mode,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Result<Report, String> {
    let errors = errors(&out.stderr, place)?;
    if mode != Mode::Check {
        // Writing prints only a summary; a file it cannot parse is still an error block.
        return match code {
            0 if errors.broken.is_empty() => Ok(Report::default()),
            2 if !errors.broken.is_empty() => Ok(report(errors.broken, None)),
            c => Err(format!("oxfmt exited {c} while writing")),
        };
    }
    let l = listing(&out.stdout)?;
    let listed: Vec<Finding> = l.listed.iter().map(|p| unformatted(p, place)).collect();
    let n = listed.len();
    match code {
        0 if n == 0 && l.all_good && l.checked.is_some() && errors.broken.is_empty() => {
            Ok(report(listed, l.checked))
        }
        1 if n > 0 && l.issues == Some(n) && l.checked.is_some() && errors.broken.is_empty() => {
            Ok(report(listed, l.checked))
        }
        2 if errors.no_target && n == 0 && errors.broken.is_empty() => Ok(report(listed, Some(0))),
        2 if !errors.broken.is_empty() && !errors.no_target => Ok(report(
            listed.into_iter().chain(errors.broken).collect(),
            None,
        )),
        c => Err(format!(
            "oxfmt exited {c} with {n} file(s) listed, {} parse error(s) and {} counted",
            errors.broken.len(),
            l.checked.map_or("none".to_owned(), |c| c.to_string())
        )),
    }
}

fn report(findings: Vec<Finding>, checked: Option<usize>) -> Report {
    Report { findings, checked }
}

/// Every line of `--check`'s stdout, each of a known kind.
fn listing(stdout: &str) -> Result<Listing, String> {
    let mut l = Listing::default();
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line == HEADER || line.starts_with(NO_CONFIG) {
            continue;
        }
        if line == ALL_GOOD {
            l.all_good = true;
        } else if let Some(rest) = line.strip_prefix("Format issues found in above ") {
            l.issues = Some(number(rest.split(' ').next())?);
        } else if let Some(rest) = line.strip_prefix("Finished in ") {
            l.checked = Some(number(
                rest.split(" on ").nth(1).and_then(|r| r.split(' ').next()),
            )?);
        } else if let Some(path) = timed(line) {
            l.listed.push(path.to_owned());
        } else {
            return Err(format!("an unknown line `{}`", super::excerpt(line)));
        }
    }
    Ok(l)
}

fn number(word: Option<&str>) -> Result<usize, String> {
    word.and_then(|w| w.parse().ok())
        .ok_or_else(|| "a summary line with no count".to_owned())
}

/// The path in `<path> (<n>ms)`.
fn timed(line: &str) -> Option<&str> {
    let (path, time) = line.rsplit_once(" (")?;
    let ms = time.strip_suffix("ms)")?;
    (!path.is_empty() && ms.bytes().all(|b| b.is_ascii_digit() || b == b'.')).then_some(path)
}

/// Every error block on stderr, each with its place, and the known lines between them.
fn errors(stderr: &str, place: Place<'_>) -> Result<Errors, String> {
    let mut e = Errors::default();
    let mut open: Option<(&str, Option<&str>)> = None;
    for line in stderr.lines() {
        let t = line.trim();
        let message = t.strip_prefix("x ").or_else(|| t.strip_prefix("× "));
        if let Some(m) = message {
            close(open.take(), place, &mut e.broken)?;
            open = Some((m.trim(), None));
        } else if let Some((m, at)) = open.as_mut() {
            if at.is_none() {
                *at = t.strip_prefix(",-[").map(|p| p.trim_end_matches(']'));
            }
            if t.is_empty() || t == "`----" {
                close(Some((m, *at)), place, &mut e.broken)?;
                open = None;
            }
        } else if t.starts_with(NO_TARGET) {
            e.no_target = true;
        } else if !(t.is_empty() || t == BROKEN_TRAILER || t.starts_with(NO_CONFIG)) {
            return Err(format!("an unknown line `{}`", super::excerpt(t)));
        }
    }
    close(open, place, &mut e.broken)?;
    Ok(e)
}

/// Ends an error block: it must have named its place.
fn close(
    block: Option<(&str, Option<&str>)>,
    place: Place<'_>,
    out: &mut Vec<Finding>,
) -> Result<(), String> {
    let Some((message, at)) = block else {
        return Ok(());
    };
    let found = at.and_then(|at| placed(message, at, place));
    let f = found.ok_or_else(|| {
        format!(
            "an error block with no place: `{}`",
            super::excerpt(message)
        )
    })?;
    out.push(f);
    Ok(())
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
    let path = parts.next()?;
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
            "clean" => include_str!("../../tests/fixtures/oxfmt-0.80.0-check-clean.txt"),
            "issues" => include_str!("../../tests/fixtures/oxfmt-0.80.0-check-issues.txt"),
            _ => include_str!("../../tests/fixtures/oxfmt-0.80.0-parse-error.txt"),
        }
    }

    #[test]
    fn reads_oxfmt_0_80_check() {
        let clean = read(Mode::Check, 0, &out(0, fixture("clean"), ""), place()).expect("clean");
        assert_eq!((clean.findings.len(), clean.checked), (0, Some(1)));
        let r = read(Mode::Check, 1, &out(1, fixture("issues"), ""), place()).expect("issues");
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
        let r = read(Mode::Check, 2, &out(2, stdout, fixture("parse")), place()).expect("read");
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
            read(Mode::Check, 2, &ignored, place())
                .expect("ignored")
                .checked,
            Some(0)
        );
    }

    #[test]
    fn output_that_does_not_explain_the_exit_is_unreadable() {
        assert!(read(Mode::Check, 1, &out(1, "", ""), place()).is_err());
        assert!(read(Mode::Check, 2, &out(2, "", "panic"), place()).is_err());
        assert!(read(Mode::Check, 0, &out(0, "src/a.ts (0ms)\n", ""), place()).is_err());
        assert!(
            read(
                Mode::Check,
                0,
                &out(0, "Checking formatting...\n", ""),
                place()
            )
            .is_err(),
            "no count"
        );
        let wrong_count = "src/a.ts (0ms)\nFormat issues found in above 2 files. Run without `--check` to fix.\nFinished in 0ms on 3 files using 1 threads.\n";
        assert!(read(Mode::Check, 1, &out(1, wrong_count, ""), place()).is_err());
        assert!(read(Mode::Fix, 0, &out(0, "Finished in 3ms", ""), place()).is_ok());
    }
}
