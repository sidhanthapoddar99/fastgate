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

/// The words that runners write for how a case ended, such as `fail` by CTest, `panicked` by Ginkgo
/// and `hook_error` by behave. A run/completed marker describes execution, and leaves the outcome to
/// the testcase child.
pub(super) fn declared_kind(e: &BytesStart<'_>, key: &str) -> Result<Option<Kind>, String> {
    match attr(e, key)?.as_deref() {
        None | Some("run" | "completed") => Ok(None),
        Some("passed" | "pass" | "success" | "ok") => Ok(Some(Kind::Passed)),
        Some("failed" | "failure" | "fail") => Ok(Some(Kind::Failed)),
        Some("error" | "errored" | "panicked" | "interrupted" | "hook_error") => {
            Ok(Some(Kind::Errored))
        }
        Some("timeout" | "timed_out" | "timedout") => Ok(Some(Kind::TimedOut)),
        Some("skipped" | "ignored" | "suppressed" | "untested") => Ok(Some(Kind::Skipped)),
        Some("disabled" | "pending") => Ok(Some(Kind::Disabled)),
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

pub(in crate::case) fn attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>, String> {
    for a in e.attributes() {
        let a = a.map_err(|err| err.to_string())?;
        if a.key.as_ref() == key {
            return unescape(&a.value).map(Some);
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

/// Decode only XML's predefined entities and numeric character references.
pub(in crate::case) fn unescape(text: &str) -> Result<String, String> {
    quick_xml::escape::unescape(text)
        .map(std::borrow::Cow::into_owned)
        .map_err(|e| e.to_string())
}
