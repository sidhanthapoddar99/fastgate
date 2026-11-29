//! `oxfmt`, which has no JSON report. With `--list-different` it prints each file it would change on
//! stdout and exits 1. A file it cannot parse is an error block on stderr, exit 2:
//!
//! ```text
//!   x Unexpected token
//!    ,-[src/broken.ts:2:1]
//! ```
//!
//! When ignore rules exclude every file it was given, it says so and exits 2 with nothing checked.

use super::Output;
use crate::finding::{Finding, Fix, Level, Place};
use crate::tool::Mode;

/// The line oxfmt prints when its ignore rules excluded every file it was given.
const ALL_IGNORED: &str = "Expected at least one target file";

pub(super) fn read(
    mode: Mode,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Result<Vec<Finding>, String> {
    let listed = match mode {
        Mode::Check => listed(&out.stdout, place),
        // Writing prints only a summary.
        Mode::Fix | Mode::FixUnsafe => Vec::new(),
    };
    let broken = parse_errors(&out.stderr, place);
    match code {
        0 if listed.is_empty() => Ok(Vec::new()),
        1 if !listed.is_empty() && broken.is_empty() => Ok(listed),
        2 if !broken.is_empty() => Ok(listed.into_iter().chain(broken).collect()),
        2 if listed.is_empty() && out.stderr.contains(ALL_IGNORED) => Ok(Vec::new()),
        c => Err(format!(
            "oxfmt exited {c} with {} file(s) listed and {} parse error(s) read",
            listed.len(),
            broken.len()
        )),
    }
}

/// One finding per file `--list-different` printed.
fn listed(stdout: &str, place: Place<'_>) -> Vec<Finding> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|path| Finding {
            file: Some(place.file(path)),
            rule: Some("format".to_owned()),
            fix: Fix::Safe,
            ..Finding::new(Level::Error, "the formatter would change this file")
        })
        .collect()
}

/// One finding per error block: the `x` line holds the message, the `,-[` line the place.
fn parse_errors(stderr: &str, place: Place<'_>) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut message: Option<&str> = None;
    for line in stderr.lines() {
        let t = line.trim_start();
        if let Some(m) = t.strip_prefix("x ").or_else(|| t.strip_prefix("× ")) {
            message = Some(m.trim());
        } else if let (Some(m), Some(at)) = (message, t.strip_prefix(",-[")) {
            if let Some(f) = placed(m, at.trim_end_matches(']'), place) {
                found.push(f);
            }
            message = None;
        }
    }
    found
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

    #[test]
    fn reads_oxfmt_0_80_list_different() {
        let o = out(
            1,
            include_str!("../../tests/fixtures/oxfmt-0.80.0-list.txt"),
            "",
        );
        let found = read(Mode::Check, 1, &o, place()).expect("read");
        let files: Vec<_> = found.iter().filter_map(|f| f.file.as_deref()).collect();
        assert_eq!(files, ["src/bad.ts", "src/ugly.ts"]);
        assert_eq!(found[0].rule.as_deref(), Some("format"));
        assert!(
            read(Mode::Check, 0, &out(0, "", ""), place())
                .expect("clean")
                .is_empty()
        );
    }

    #[test]
    fn reads_a_parse_error_and_the_all_ignored_case() {
        let stderr = include_str!("../../tests/fixtures/oxfmt-0.80.0-parse-error.txt");
        let found = read(Mode::Check, 2, &out(2, "src/bad.ts\n", stderr), place()).expect("read");
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].file.as_deref(), Some("src/broken.ts"));
        assert_eq!((found[1].line, found[1].column), (Some(2), Some(1)));
        assert_eq!(found[1].message, "Unexpected token");
        let ignored = out(
            2,
            "",
            "Expected at least one target file. All matched files may have been excluded by ignore rules.\n",
        );
        assert!(
            read(Mode::Check, 2, &ignored, place())
                .expect("ignored")
                .is_empty()
        );
    }

    #[test]
    fn output_that_does_not_explain_the_exit_is_unreadable() {
        assert!(read(Mode::Check, 1, &out(1, "", ""), place()).is_err());
        assert!(read(Mode::Check, 2, &out(2, "", "panic"), place()).is_err());
        assert!(read(Mode::Check, 0, &out(0, "a.ts\n", ""), place()).is_err());
        assert!(
            read(Mode::Fix, 0, &out(0, "Finished in 3ms", ""), place())
                .expect("fix")
                .is_empty()
        );
    }
}
