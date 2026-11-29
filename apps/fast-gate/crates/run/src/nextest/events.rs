//! nextest's streamed libtest JSON: one line per event. A test's end becomes a case result as it
//! happens, for live progress and for a run that is killed before its report is written.

use crate::case::{CaseId, CaseResult, Reported};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// What one stdout line of a run is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A case ended.
    Case(CaseResult),
    /// Another libtest event, such as a test or suite starting.
    Event,
    /// Not a libtest event: ordinary output, which belongs in the log.
    Other,
}

/// Reads one line. `suites` maps the event name's prefix, `<package>::<binary name>`, to the
/// binary ID the list gave.
pub fn read(line: &str, suites: &BTreeMap<String, String>) -> Line {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Line::Other;
    };
    if v.get("type").and_then(Value::as_str) != Some("test") {
        return if v.get("type").is_some() {
            Line::Event
        } else {
            Line::Other
        };
    }
    let reported = match v.get("event").and_then(Value::as_str) {
        Some("ok") => Reported::Passed,
        Some("failed") => Reported::Failed,
        Some("ignored") => Reported::Skipped,
        Some("timeout") => Reported::TimedOut,
        _ => return Line::Event,
    };
    let Some(name) = v.get("name").and_then(Value::as_str) else {
        return Line::Other;
    };
    let Some((suite, test)) = name.split_once('$') else {
        return Line::Other;
    };
    let binary = suites.get(suite).map_or(suite, String::as_str);
    let duration = v
        .get("exec_time")
        .and_then(Value::as_f64)
        .and_then(|s| Duration::try_from_secs_f64(s).ok());
    let mut r = CaseResult::new(CaseId(format!("{binary} {test}")), reported, duration);
    if let Some(out) = v.get("stdout").and_then(Value::as_str) {
        r.output = out.to_owned();
    }
    Line::Case(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_become_cases_named_by_binary_id() {
        let suites =
            BTreeMap::from([("probe-pkg::my_it".to_owned(), "probe-pkg::my_it".to_owned())]);
        let ok =
            r#"{"type":"test","event":"ok","name":"probe-pkg::my_it$it_works","exec_time":0.25}"#;
        let Line::Case(c) = read(ok, &suites) else {
            panic!("a case");
        };
        assert_eq!(c.id.0, "probe-pkg::my_it it_works");
        assert_eq!(c.duration, Some(Duration::from_millis(250)));
        let failed = r#"{"type":"test","event":"failed","name":"a::b$t","stdout":"boom"}"#;
        let Line::Case(c) = read(failed, &suites) else {
            panic!("a case");
        };
        assert_eq!((c.reported, c.output.as_str()), (Reported::Failed, "boom"));
        assert_eq!(
            read(r#"{"type":"suite","event":"started"}"#, &suites),
            Line::Event
        );
        assert_eq!(read("   Compiling x", &suites), Line::Other);
    }
}
