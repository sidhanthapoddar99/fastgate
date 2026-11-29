//! `tsc --pretty false`, which has no JSON report. One finding per line:
//!
//! ```text
//! src/types.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.
//! error TS5023: Unknown compiler option 'foo'.
//! ```
//!
//! An indented line continues the finding above it. Any other line is unreadable, so a change in
//! tsc's format is caught, not dropped.

use super::Report;
use crate::finding::{Finding, Fix, Level, Place};
use std::path::Path;

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Report, String> {
    let mut found: Vec<Finding> = Vec::new();
    let mut sources = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(f) = finding(line, place).filter(|_| sources.is_empty()) {
            found.push(f);
            continue;
        }
        if Path::new(line).is_absolute() && line.len() <= 4096 && !line.contains(['\r', '\0']) {
            sources.push(line.to_owned());
            continue;
        }
        if line.starts_with(' ') && sources.is_empty() {
            if finding(line.trim_start(), place).is_some() {
                return Err("an indented diagnostic cannot be continuation text".into());
            }
            let last = found
                .last_mut()
                .ok_or("an indented line with no finding above it")?;
            last.message.push('\n');
            last.message.push_str(line.trim());
            continue;
        }
        return Err("an unknown diagnostic line".into());
    }
    Ok(Report {
        findings: found,
        sources,
        ..Report::default()
    })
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
        let (l, c) = numbers.split_once(',')?;
        f.file = Some(place.file(path));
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
        let text = include_str!("../../tests/fixtures/tsc-7.0.2.txt");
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
