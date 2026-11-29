//! Reading a JUnit XML report into case results, because most runners can write one. A case's ID is
//! its `classname`, a space, and its `name`, which for nextest is the test program and the test.
//!
//! The reader is strict, because a report is evidence: the root must be `<testsuites>` or
//! `<testsuite>`, the document must close it, a `<testcase>` must have a name, and every suite's
//! `tests`, `failures` with `errors`, and `skipped`, when it gives them, must be those of the cases
//! inside it. An empty file, an HTML page or a cut-off report is an error, never an empty list of
//! cases.
//!
//! A runner that retries writes each earlier failed attempt as a `flakyFailure`, `flakyError`,
//! `rerunFailure` or `rerunError` inside the case; each is kept as an earlier attempt.

use crate::case::{CaseId, CaseResult, Reported};
pub use file::read_copy;
#[cfg(test)]
use file::read_kept;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::time::Duration;

/// The cases in a JUnit document, or why it could not be read.
pub fn parse(xml: &str) -> Result<Vec<CaseResult>, String> {
    let mut reader = Reader::from_str(xml);
    let mut doc = Doc::default();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
        if matches!(event, Event::Eof) {
            break;
        }
        doc.event(event)?;
    }
    doc.finish()
}

/// The reader's state.
#[derive(Default)]
struct Doc {
    cases: Vec<CaseResult>,
    open: Option<CaseResult>,
    /// The text of the failure or output element being read, whole.
    part: Option<String>,
    depth: usize,
    seen_root: bool,
    closed: bool,
    /// The whole texts of the open case's output elements so far.
    parts: Vec<String>,
    /// The suites that are open, outermost first, each with the totals it declares and those of
    /// the cases read inside it so far.
    suites: Vec<Totals>,
    /// How the open case ended, by the element that said so.
    kind: Option<Kind>,
}

/// How one case ended, as a suite's totals count it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Passed,
    Failed,
    Errored,
    TimedOut,
    Skipped,
    Disabled,
    NotRun,
}

impl Kind {
    fn reported(self) -> Reported {
        match self {
            Self::Passed => Reported::Passed,
            Self::Failed | Self::Errored => Reported::Failed,
            Self::TimedOut => Reported::TimedOut,
            Self::Skipped | Self::Disabled | Self::NotRun => Reported::Skipped,
        }
    }
}

/// One suite's totals: those it declares and those of its cases.
#[derive(Debug, Default)]
struct Totals {
    name: String,
    declared_tests: Option<usize>,
    /// `failures` and `errors` together, when either is given.
    declared_failed: Option<usize>,
    declared_skipped: Option<usize>,
    declared_disabled: Option<usize>,
    tests: usize,
    failed: usize,
    skipped: usize,
    disabled: usize,
}

impl Doc {
    /// Takes one event of the document.
    fn event(&mut self, event: Event<'_>) -> Result<(), String> {
        match event {
            Event::Start(e) => {
                self.root(&e)?;
                self.depth += 1;
                self.start(&e, false)?;
            }
            Event::Empty(e) => {
                self.root(&e)?;
                self.start(&e, true)?;
                if is_suite(e.name().as_ref()) {
                    self.close_suite()?;
                }
                if self.depth == 0 {
                    self.closed = true;
                }
            }
            Event::Text(t) => self.text(&t.xml10_content()),
            Event::CData(t) => self.text(&t.xml10_content()),
            Event::GeneralRef(r) => self.text(&unescape(&format!("&{};", r.into_inner()))),
            Event::End(e) => {
                self.depth -= 1;
                if self.depth == 0 {
                    self.closed = true;
                }
                self.end(e.name().as_ref());
                if is_suite(e.name().as_ref()) {
                    self.close_suite()?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The cases, once the whole document was read and it holds up.
    fn finish(self) -> Result<Vec<CaseResult>, String> {
        match (self.seen_root, self.closed) {
            (false, _) => Err("the document has no root element".into()),
            (true, false) => Err("the document ends before its root element closes".into()),
            (true, true) => Ok(self.cases),
        }
    }

    /// Checks the first element is a JUnit root, and that nothing follows the root.
    fn root(&mut self, e: &BytesStart<'_>) -> Result<(), String> {
        if self.closed {
            return Err("an element follows the root element".into());
        }
        if !self.seen_root {
            let qname = e.name();
            let name: &str = qname.as_ref();
            if name != "testsuites" && name != "testsuite" {
                return Err(format!(
                    "the root element is <{name}>, not <testsuites> or <testsuite>"
                ));
            }
            self.seen_root = true;
        }
        Ok(())
    }

    fn start(&mut self, e: &BytesStart<'_>, empty: bool) -> Result<(), String> {
        let name = e.name();
        let name: &str = name.as_ref();
        match name {
            "testsuite" | "testsuites" => self.suites.push(totals(e)?),
            "testcase" => {
                if self.open.is_some() {
                    return Err("a <testcase> starts inside another <testcase>".into());
                }
                let case = testcase(e)?;
                self.parts.clear();
                self.kind = declared_kind(e, "status")?;
                if let Some(result) = declared_kind(e, "result")? {
                    self.set_kind(result)?;
                }
                if empty {
                    self.close_case(case);
                } else {
                    self.open = Some(case);
                }
            }
            "failure" | "error" => {
                self.case_of(name)?;
                let kind = if attr(e, "type")?.is_some_and(|t| t.contains("timeout")) {
                    Kind::TimedOut
                } else if name == "failure" {
                    Kind::Failed
                } else {
                    Kind::Errored
                };
                self.set_kind(kind)?;
                let c = self.case_of(name)?;
                c.message = c.message.take().or(attr(e, "message")?);
                self.part = (!empty).then(String::new);
            }
            "flakyFailure" | "flakyError" | "rerunFailure" | "rerunError" => {
                let time = time_of(e)?;
                self.case_of(name)?.earlier.push(time);
            }
            "skipped" | "disabled" | "notrun" | "not-run" => {
                self.case_of(name)?;
                let kind = match name {
                    "skipped" => Kind::Skipped,
                    "disabled" => Kind::Disabled,
                    _ => Kind::NotRun,
                };
                self.set_kind(kind)?;
            }
            "system-out" | "system-err" => self.part = (!empty).then(String::new),
            _ => {}
        }
        Ok(())
    }

    fn set_kind(&mut self, kind: Kind) -> Result<(), String> {
        match self.kind {
            Some(old) if old.reported() != kind.reported() => {
                // A timeout is a more precise failure, and some producers mark the same
                // failed case as timed out in its detail element.
                if matches!((old, kind), (Kind::Failed, Kind::TimedOut)) {
                    self.kind = Some(kind);
                } else {
                    return Err(format!("a case has both {old:?} and {kind:?} outcomes"));
                }
            }
            Some(Kind::Disabled | Kind::NotRun) if kind == Kind::Skipped => {}
            _ => self.kind = Some(kind),
        }
        Ok(())
    }

    /// A case is whole: it is kept, and every open suite counts it.
    fn close_case(&mut self, mut case: CaseResult) {
        // A plain JUnit testcase records success by having no outcome element.
        let kind = self.kind.take().unwrap_or(Kind::Passed);
        case.reported = kind.reported();
        for s in &mut self.suites {
            s.tests += 1;
            match kind {
                Kind::Passed => {}
                Kind::Failed | Kind::Errored | Kind::TimedOut => s.failed += 1,
                Kind::Skipped => s.skipped += 1,
                Kind::Disabled | Kind::NotRun => s.disabled += 1,
            }
        }
        self.cases.push(case);
    }

    /// A suite ends: the totals it declares must be those of its cases, because a suite that
    /// counts a failure no case shows has lost that case.
    fn close_suite(&mut self) -> Result<(), String> {
        let Some(t) = self.suites.pop() else {
            return Ok(());
        };
        for (what, declared, held) in [
            ("cases", t.declared_tests, t.tests),
            ("failed or errored cases", t.declared_failed, t.failed),
            ("skipped cases", t.declared_skipped, t.skipped),
            ("disabled cases", t.declared_disabled, t.disabled),
        ] {
            if let Some(n) = declared
                && n != held
            {
                return Err(format!(
                    "suite `{}` says {n} {what} but holds {held}",
                    t.name
                ));
            }
        }
        Ok(())
    }

    /// The open case an outcome element belongs to; one outside any case is an error, because
    /// a failure that names no case cannot be judged and must not be dropped.
    fn case_of(&mut self, element: &str) -> Result<&mut CaseResult, String> {
        self.open
            .as_mut()
            .ok_or_else(|| format!("a <{element}> lies outside any <testcase>"))
    }

    fn text(&mut self, text: &str) {
        if let Some(part) = self.part.as_mut() {
            part.push_str(text);
        }
    }

    /// Ends an element. A failure's or an output's whole text joins the case's output, unless the
    /// output already holds that whole text, as when a runner writes the same output twice.
    fn end(&mut self, name: &str) {
        match name {
            "testcase" => {
                if let Some(c) = self.open.take() {
                    self.close_case(c);
                }
            }
            "failure" | "error" | "system-out" | "system-err" => {
                let part = self.part.take().unwrap_or_default();
                // Only an element whose whole text was already kept is left out, as when a
                // runner writes the same output twice; text that merely occurs inside another
                // element is its own.
                let repeated = self.parts.contains(&part);
                if !repeated && !part.is_empty() {
                    self.parts.push(part.clone());
                }
                if let Some(c) = self.open.as_mut()
                    && !part.is_empty()
                    && !repeated
                {
                    if !c.output.is_empty() && !c.output.ends_with('\n') {
                        c.output.push('\n');
                    }
                    c.output.push_str(&part);
                }
            }
            _ => {}
        }
    }
}

fn is_suite(name: &str) -> bool {
    name == "testsuite" || name == "testsuites"
}

/// The totals a suite element declares.
fn totals(e: &BytesStart<'_>) -> Result<Totals, String> {
    let count = |key: &str| -> Result<Option<usize>, String> {
        attr(e, key)?
            .map(|n| {
                n.trim()
                    .parse()
                    .map_err(|_| format!("a suite's `{key}` is `{n}`, not a count"))
            })
            .transpose()
    };
    let (failures, errors) = (count("failures")?, count("errors")?);
    let declared_failed = match (failures, errors) {
        (Some(failures), Some(errors)) => Some(
            failures
                .checked_add(errors)
                .ok_or("the suite's failure and error counts overflow")?,
        ),
        (failures, errors) => failures.or(errors),
    };
    Ok(Totals {
        name: attr(e, "name")?.unwrap_or_default(),
        declared_tests: count("tests")?,
        declared_failed,
        declared_skipped: count("skipped")?,
        declared_disabled: count("disabled")?,
        ..Totals::default()
    })
}

/// The JUnit outcome spellings produced by supported runners. A run/completed
/// marker describes execution, and leaves the outcome to the testcase child.
fn declared_kind(e: &BytesStart<'_>, key: &str) -> Result<Option<Kind>, String> {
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

fn testcase(e: &BytesStart<'_>) -> Result<CaseResult, String> {
    let name = attr(e, "name")?.ok_or("a <testcase> has no name")?;
    let id = match attr(e, "classname")? {
        Some(class) if !class.is_empty() => format!("{class} {name}"),
        _ => name,
    };
    Ok(CaseResult::new(CaseId(id), Reported::Passed, time_of(e)?))
}

/// An element's `time`, in seconds, when it has one.
fn time_of(e: &BytesStart<'_>) -> Result<Option<Duration>, String> {
    attr(e, "time")?.map(|t| seconds(&t)).transpose()
}

fn attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>, String> {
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
fn unescape(s: &str) -> String {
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

mod file;
#[cfg(test)]
mod tests;
