//! Evidence fields read from JUnit XML attributes.

use super::{Kind, Totals};
use crate::case::{CaseId, CaseResult, Reported};
use quick_xml::events::BytesStart;
use std::time::Duration;

/// The totals a suite element declares.
pub(super) fn totals(e: &BytesStart<'_>) -> Result<Totals, String> {
    let count = |key: &str| -> Result<Option<usize>, String> {
        attr(e, key)?
            .map(|n| {
                n.trim()
                    .parse()
                    .map_err(|_| format!("a suite's `{key}` is `{n}`, not a count"))
            })
            .transpose()
    };
    Ok(Totals {
        name: attr(e, "name")?.unwrap_or_default(),
        declared_tests: count("tests")?,
        declared_failed: count("failures")?,
        declared_errors: count("errors")?,
        declared_skipped: count("skipped")?,
        declared_disabled: count("disabled")?,
        ..Totals::default()
    })
}

/// The JUnit outcome spellings produced by supported runners. A run/completed
/// marker describes execution, and leaves the outcome to the testcase child.
pub(super) fn declared_kind(e: &BytesStart<'_>, key: &str) -> Result<Option<Kind>, String> {
    match attr(e, key)?.as_deref() {
        None | Some("run" | "completed") => Ok(None),
        Some("passed" | "pass" | "success" | "ok") => Ok(Some(Kind::Passed)),
        Some("failed" | "failure") => Ok(Some(Kind::Failed)),
        Some("error" | "errored") => Ok(Some(Kind::Errored)),
        Some("timeout" | "timed_out") => Ok(Some(Kind::TimedOut)),
        Some("skipped" | "ignored" | "suppressed") => Ok(Some(Kind::Skipped)),
        Some("disabled") => Ok(Some(Kind::Disabled)),
        Some("notrun" | "not-run" | "not_run") => Ok(Some(Kind::NotRun)),
        Some(other) => Err(format!("a testcase has unknown {key} `{other}`")),
    }
}

pub(super) fn testcase(e: &BytesStart<'_>) -> Result<CaseResult, String> {
    let name = attr(e, "name")?
        .filter(|n| !n.trim().is_empty())
        .ok_or("a <testcase> has no name")?;
    let id = match attr(e, "classname")? {
        Some(class) if !class.is_empty() => format!("{class} {name}"),
        _ => name,
    };
    Ok(CaseResult::new(CaseId(id), Reported::Passed, time_of(e)?))
}

/// An element's `time`, in seconds, when it has one.
pub(super) fn time_of(e: &BytesStart<'_>) -> Result<Option<Duration>, String> {
    attr(e, "time")?.map(|t| seconds(&t)).transpose()
}

pub(super) fn attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>, String> {
    for a in e.attributes() {
        let a = a.map_err(|err| err.to_string())?;
        if a.key.as_ref() == key {
            return Ok(Some(unescape(&a.value)));
        }
    }
    Ok(None)
}

fn seconds(text: &str) -> Result<Duration, String> {
    let secs: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("`{text}` is not a time in seconds"))?;
    Duration::try_from_secs_f64(secs).map_err(|_| format!("`{text}` is not a time in seconds"))
}

/// XML's five named entities and numeric character references.
pub(super) fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let entity = &tail[1..end];
        let ch = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}
