//! `tsc --pretty false`, which has no JSON report. One finding per line:
//!
//! ```text
//! src/types.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.
//! error TS5023: Unknown compiler option 'foo'.
//! ```
//!
//! An indented line continues the finding above it. Any other line is unreadable, so a change in
//! tsc's format is caught, not dropped.

use crate::parse::Report;
use fastgate_diag::findings::finding::{Finding, Fix, Level, Place};
use std::path::{Component, Path};

#[derive(Clone, Copy)]
enum Phase {
    Start,
    Diagnostics,
    Inventory,
}

enum Record<'a> {
    Diagnostic(Finding),
    Continuation(&'a str),
    Source(&'a str),
}

impl Phase {
    fn advance(self, record: Record<'_>, report: &mut Report) -> Result<Self, &'static str> {
        match (self, record) {
            (_, Record::Source(path)) => {
                report.sources.push(path.to_owned());
                Ok(Self::Inventory)
            }
            (Self::Inventory, _) => Err("a diagnostic follows the TypeScript inventory"),
            (_, Record::Diagnostic(finding)) => {
                report.findings.push(finding);
                Ok(Self::Diagnostics)
            }
            (Self::Diagnostics, Record::Continuation(text)) => {
                let last = report.findings.last_mut().ok_or("missing diagnostic")?;
                last.message.push('\n');
                last.message.push_str(text);
                Ok(Self::Diagnostics)
            }
            (Self::Start, Record::Continuation(_)) => Err("an indented line has no diagnostic"),
        }
    }
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Report, String> {
    let mut report = Report::default();
    let mut phase = Phase::Start;
    for (index, line) in stdout.lines().enumerate() {
        if !line.trim().is_empty() {
            phase = record(line, place)
                .and_then(|item| phase.advance(item, &mut report))
                .map_err(|why| {
                    crate::parse::bad_line(&format!("{why} at line {}", index + 1), line)
                })?;
        }
    }
    Ok(report)
}

fn record<'a>(line: &'a str, place: Place<'_>) -> Result<Record<'a>, &'static str> {
    if let Some(f) = finding(line, place) {
        return Ok(Record::Diagnostic(f));
    }
    if line.starts_with(' ') {
        if finding(line.trim_start(), place).is_some() {
            return Err("an indented diagnostic cannot be continuation text");
        }
        return Ok(Record::Continuation(line.trim()));
    }
    if Path::new(line).is_absolute() && line.len() <= 4096 && !line.contains(['\r', '\0']) {
        return Ok(Record::Source(line));
    }
    Err("an unknown diagnostic line")
}

/// One `path(line,col): level TSnnnn: message` or `level TSnnnn: message` line.
fn finding(line: &str, place: Place<'_>) -> Option<Finding> {
    let (at, rest) = match line.split_once("): ") {
        Some((head, rest)) if head.ends_with(|c: char| c.is_ascii_digit()) => (Some(head), rest),
        _ => (None, line),
    };
    let (level_word, rest) = rest.split_once(' ')?;
    let level = match level_word {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "message" => Level::Note,
        _ => return None,
    };
    let (rule, message) = rest.split_once(": ")?;
    if !rule
        .strip_prefix("TS")
        .is_some_and(|n| n.len() >= 4 && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut f = Finding {
        rule: Some(rule.to_owned()),
        fix: Fix::None,
        ..Finding::new(level, message)
    };
    if let Some(at) = at {
        let (path, numbers) = at.rsplit_once('(')?;
        let file = place.file(path);
        // An outside relative path remains as reported, with its parent steps.
        if super::super::configs::unverified_parent(Path::new(path))
            || Path::new(&file)
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return None;
        }
        let (l, c) = numbers.split_once(',')?;
        f.file = Some(file);
        f.line = Some(l.parse().ok().filter(|&n| n > 0)?);
        f.column = Some(c.parse().ok().filter(|&n| n > 0)?);
    }
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place<'static> {
        Place {
            root: Path::new("/p"),
            cwd: Path::new("/p/web"),
        }
    }

    #[test]
    fn reads_tsc_7_plain_output() {
        let text = include_str!("../../../../tests/fixtures/tsc-7.0.2.txt");
        let found = read(text, place()).expect("read").findings;
        assert_eq!(found.len(), 4);
        assert_eq!(found[1].file.as_deref(), Some("web/src/types.ts"));
        assert_eq!((found[1].line, found[1].column), (Some(1), Some(7)));
        assert_eq!(found[1].rule.as_deref(), Some("TS2322"));
        assert_eq!(
            found[1].message,
            "Type 'string' is not assignable to type 'number'."
        );
    }

    #[test]
    fn reads_a_run_wide_error_a_continuation_and_a_path_with_brackets() {
        let text = "error TS5023: Unknown compiler option 'foo'.\nsrc/a (1).ts(3,4): error TS2345: Argument bad.\n  Type 'x' is not 'y'.\n";
        let found = read(text, place()).expect("read").findings;
        assert_eq!(found[0].file, None);
        assert_eq!(found[0].rule.as_deref(), Some("TS5023"));
        assert_eq!(found[1].file.as_deref(), Some("web/src/a (1).ts"));
        assert_eq!(found[1].message, "Argument bad.\nType 'x' is not 'y'.");
    }

    #[test]
    fn an_unknown_line_is_unreadable() {
        assert!(read("Segmentation fault\n", place()).is_err());
        assert!(read("  dangling\n", place()).is_err());
        assert_eq!(read("", place()).expect("clean"), Report::default());
    }
}
