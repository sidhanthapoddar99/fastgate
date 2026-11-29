//! nextest's streamed libtest JSON, `libtest-json-plus`: one line per event. A test's end becomes a
//! case result as it happens, for live progress and for a run that is killed before its report is
//! written. The stream also gives the inventory, with no separate list step: a suite's events name
//! its test program, and every case that ended, apart from ignored ones, was selected.
//!
//! A suite's `test_count` is not used: nextest 0.9.152 ends a suite early when a case fails and
//! starts it again later, and under a filter it counts an ignored case that never gets an event.
//! Whether the stream is whole is judged by the caller from nextest's exit, and here only by
//! every started suite having ended.

use crate::case::{CaseId, CaseResult, Reported};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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

/// The test programs whose events share one name prefix, `<crate>::<binary name>`. A library, a
/// binary and an integration test of one package can share it, and a test event carries only the
/// prefix, so a prefix with more than one program cannot say which program a case belongs to.
#[derive(Debug, Clone, Default)]
struct Suite {
    /// nextest's binary IDs seen under this prefix, from the suites' `nextest` fields.
    ids: BTreeSet<String>,
    /// Started and not yet ended.
    open: bool,
}

impl Suite {
    /// The one program under this prefix, if there is exactly one with a known kind.
    fn id(&self) -> Option<&str> {
        match (self.ids.len(), self.ids.first()) {
            (1, Some(id)) if !id.is_empty() => Some(id),
            _ => None,
        }
    }
}

/// The stream so far.
#[derive(Debug, Default)]
pub struct Stream {
    /// Keyed by the event name's prefix.
    suites: BTreeMap<String, Suite>,
    /// The cases that ended, apart from ignored ones, in order, each once.
    cases: Vec<CaseId>,
    seen: BTreeSet<CaseId>,
    /// A case ended under a prefix that did not name one program.
    unresolved: bool,
    /// Cases that started and have not ended, by event name. nextest does not announce every
    /// case's start, but one it announced and never ended leaves the stream in doubt.
    running: BTreeSet<String>,
}

impl Stream {
    /// Reads one line.
    pub fn read(&mut self, line: &str) -> Line {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Line::Other;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("suite") => {
                self.suite(&v);
                Line::Event
            }
            Some("test") => self.test(&v),
            Some(_) => Line::Event,
            None => Line::Other,
        }
    }

    /// The cases the run selected, when the stream shows no gap: some suite started, each one
    /// ended, each named a test program of a known kind, and every case that started ended. `None` leaves the caller to list the
    /// cases. Whether nextest ran every selected case is the caller's to judge from its exit.
    pub fn inventory(&self) -> Option<Vec<CaseId>> {
        let whole = !self.suites.is_empty()
            && !self.unresolved
            && self.running.is_empty()
            && self.suites.values().all(|s| !s.open && s.id().is_some());
        whole.then(|| self.cases.clone())
    }

    /// Whether the stream showed case `id` end.
    pub fn ended(&self, id: &CaseId) -> bool {
        self.seen.contains(id)
    }

    /// Whether any suite started: nextest built the test programs and began the run.
    pub fn started(&self) -> bool {
        !self.suites.is_empty()
    }

    fn suite(&mut self, v: &Value) {
        let Some(info) = v.get("nextest") else {
            return;
        };
        let field = |k: &str| info.get(k).and_then(Value::as_str).unwrap_or_default();
        let key = format!("{}::{}", field("crate"), field("test_binary"));
        let suite = self.suites.entry(key).or_default();
        suite.ids.insert(binary_id(
            field("crate"),
            field("test_binary"),
            field("kind"),
        ));
        match v.get("event").and_then(Value::as_str) {
            Some("started") => suite.open = true,
            Some("ok" | "failed") => suite.open = false,
            _ => {}
        }
    }

    fn test(&mut self, v: &Value) -> Line {
        let name = v.get("name").and_then(Value::as_str);
        let reported = match v.get("event").and_then(Value::as_str) {
            Some("ok") => Reported::Passed,
            Some("failed") => Reported::Failed,
            Some("ignored") => Reported::Skipped,
            Some("started") => {
                self.running.extend(name.map(str::to_owned));
                return Line::Event;
            }
            _ => return Line::Event,
        };
        if let Some(n) = name {
            self.running.remove(n);
        }
        let Some((prefix, test)) = v
            .get("name")
            .and_then(Value::as_str)
            .and_then(|n| n.split_once('$'))
        else {
            return Line::Other;
        };
        // A case whose program is unknown gets an ID no real case has, `?` and the prefix, because
        // no crate name holds `?`: it shows as progress but never stands for a selected case.
        let id = match self.suites.get(prefix).and_then(Suite::id) {
            Some(binary) => CaseId(format!("{binary} {test}")),
            None => {
                self.unresolved = true;
                CaseId(format!("?{prefix} {test}"))
            }
        };
        if reported != Reported::Skipped && self.seen.insert(id.clone()) {
            self.cases.push(id.clone());
        }
        let duration = v
            .get("exec_time")
            .and_then(Value::as_f64)
            .and_then(|s| Duration::try_from_secs_f64(s).ok());
        let mut r = CaseResult::new(id, reported, duration);
        if let Some(out) = v.get("stdout").and_then(Value::as_str) {
            r.output = out.to_owned();
        }
        Line::Case(r)
    }
}

/// nextest's binary ID from a test program's crate, name and kind: the crate alone for its
/// library, `<crate>::<name>` for an integration test, `<crate>::<kind>/<name>` for the rest. An
/// unknown kind gives an empty ID, which leaves the inventory in doubt.
fn binary_id(krate: &str, name: &str, kind: &str) -> String {
    match kind {
        "lib" | "proc-macro" | "rlib" | "dylib" | "cdylib" | "staticlib" => krate.to_owned(),
        "test" => format!("{krate}::{name}"),
        "bin" | "example" | "bench" => format!("{krate}::{kind}/{name}"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite(event: &str, krate: &str, bin: &str, kind: &str, count: usize) -> String {
        format!(
            r#"{{"type":"suite","event":"{event}","test_count":{count},"nextest":{{"crate":"{krate}","test_binary":"{bin}","kind":"{kind}"}}}}"#
        )
    }

    #[test]
    fn events_become_cases_named_by_binary_id() {
        let mut s = Stream::default();
        assert_eq!(
            s.read(&suite("started", "probe-pkg", "my_it", "test", 1)),
            Line::Event
        );
        let ok =
            r#"{"type":"test","event":"ok","name":"probe-pkg::my_it$it_works","exec_time":0.25}"#;
        let Line::Case(c) = s.read(ok) else {
            panic!("a case");
        };
        assert_eq!(c.id.0, "probe-pkg::my_it it_works");
        assert_eq!(c.duration, Some(Duration::from_millis(250)));
        let failed = r#"{"type":"test","event":"failed","name":"a::b$t","stdout":"boom"}"#;
        let Line::Case(c) = s.read(failed) else {
            panic!("a case");
        };
        assert_eq!((c.reported, c.output.as_str()), (Reported::Failed, "boom"));
        assert_eq!(s.read("   Compiling x"), Line::Other);
    }

    /// nextest 0.9.152's own stream for a library with a passing, a failing and an ignored
    /// case: the suite ends after the failure and starts again for the rest.
    const SPLIT: &str = r#"{"type":"suite","event":"started","test_count":3,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"test","event":"started","name":"p::p$tests::c"}
{"type":"test","event":"ignored","name":"p::p$tests::c"}
{"type":"test","event":"failed","name":"p::p$tests::b","exec_time":0.003,"stdout":"boom"}
{"type":"suite","event":"failed","passed":0,"failed":1,"ignored":1,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"suite","event":"started","test_count":3,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}
{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}
{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":1,"nextest":{"crate":"p","test_binary":"p","kind":"lib"}}"#;

    #[test]
    fn a_whole_stream_is_the_inventory_and_an_open_one_is_not() {
        let mut s = Stream::default();
        assert_eq!(s.inventory(), None, "no suite started");
        let lines: Vec<&str> = SPLIT.lines().collect();
        for l in &lines[..6] {
            s.read(l);
        }
        assert_eq!(s.inventory(), None, "the suite started again and is open");
        for l in &lines[6..] {
            s.read(l);
        }
        let ids: Vec<String> = s
            .inventory()
            .expect("whole")
            .into_iter()
            .map(|c| c.0)
            .collect();
        assert_eq!(
            ids,
            ["p tests::b", "p tests::a"],
            "the ignored case is not selected"
        );
    }

    #[test]
    fn programs_that_share_a_prefix_leave_the_stream_in_doubt() {
        let mut s = Stream::default();
        s.read(&suite("started", "foo", "foo", "lib", 1));
        s.read(&suite("started", "foo", "foo", "bin", 1));
        let Line::Case(c) =
            s.read(r#"{"type":"test","event":"ok","name":"foo::foo$tests::works"}"#)
        else {
            panic!("a case");
        };
        assert_eq!(
            c.id.0, "?foo::foo tests::works",
            "never the library's or the binary's ID"
        );
        s.read(&suite("ok", "foo", "foo", "lib", 1));
        s.read(&suite("ok", "foo", "foo", "bin", 1));
        assert_eq!(
            s.inventory(),
            None,
            "the list has to say which program is which"
        );
    }

    #[test]
    fn binary_ids_follow_nextests_rule() {
        assert_eq!(binary_id("p-q", "p_q", "lib"), "p-q");
        assert_eq!(binary_id("p", "it", "test"), "p::it");
        assert_eq!(binary_id("p", "tool", "bin"), "p::bin/tool");
        assert_eq!(binary_id("p", "x", "mystery"), "");
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    #[test]
    fn a_case_that_started_and_never_ended_leaves_the_stream_in_doubt() {
        let suite = |event: &str| {
            format!(
                r#"{{"type":"suite","event":"{event}","test_count":2,"nextest":{{"crate":"p","test_binary":"p","kind":"lib"}}}}"#
            )
        };
        let mut s = Stream::default();
        for l in [
            suite("started"),
            r#"{"type":"test","event":"started","name":"p::p$tests::a"}"#.to_owned(),
            r#"{"type":"test","event":"ok","name":"p::p$tests::a","exec_time":0.003}"#.to_owned(),
            r#"{"type":"test","event":"started","name":"p::p$tests::b"}"#.to_owned(),
            suite("ok"),
        ] {
            s.read(&l);
        }
        assert_eq!(
            s.inventory(),
            None,
            "b started and never ended, so a list must say what ran"
        );
    }
}
