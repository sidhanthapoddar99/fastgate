//! Reading a JUnit XML report into case results, because most runners can write one. A case's ID is
//! its `classname`, a space, and its `name`.
//!
//! The reader is strict, because a report is evidence: the root must be `<testsuites>` or
//! `<testsuite>`, the document must close it, a `<testcase>` must have a name, and every suite's
//! `tests`, `failures` with `errors`, and `skipped`, when it gives them, must be those of the cases
//! inside it. An empty file, an HTML page or a cut-off report is an error, never an empty list of
//! cases.
//!
//! A runner that retries writes each earlier failed attempt as a `flakyFailure`, `flakyError`,
//! `rerunFailure` or `rerunError` inside the case; each is kept as an earlier attempt.
//! A retry-aware reporter can instead give a per-case `fastgate.retries` property. Only an
//! explicit count proves that a case passed on its first attempt.
//! `fastgate.retry-count-unknown` marks invalid retry metadata without inventing a count.

use crate::case::{CaseId, CaseResult, Reported};
use attributes::{attr, declared_kind, testcase, time_of, totals, unescape};
pub(super) mod attributes;
#[cfg(test)]
use file::read_kept;
pub use file::{number_duplicates, read_copy};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
#[cfg(test)]
use std::time::Duration;

const MAX_RETRIES: usize = 100_000;

/// The cases in a JUnit document, or why it could not be read.
pub fn parse(xml: &str) -> Result<Vec<CaseResult>, String> {
    Doc::default().read(xml)
}

/// As [`parse`], but a case is named by the suites it lies in, as in Bun's report: the outermost,
/// which is its file, then a space, then the inner ones and its own name joined by ` > `.
pub fn parse_by_suite(xml: &str) -> Result<Vec<CaseResult>, String> {
    let doc = Doc {
        by_suite: true,
        ..Doc::default()
    };
    doc.read(xml)
}

/// The reader's state.
#[derive(Default)]
struct Doc {
    by_suite: bool,
    cases: Vec<CaseResult>,
    open: Option<CaseResult>,
    case_depth: usize,
    earlier_kind: Option<Earlier>,
    case_properties: bool,
    total_retries: usize,
    /// The text of the failure or output element being read, whole.
    part: Option<String>,
    depth: usize,
    seen_root: bool,
    closed: bool,
    /// The whole texts of the open case's output elements so far.
    parts: Vec<String>,
    messages: Vec<String>,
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
    TimeoutError,
    Skipped,
    Disabled,
    NotRun,
}

impl Kind {
    fn reported(self) -> Reported {
        match self {
            Self::Passed => Reported::Passed,
            Self::Failed | Self::Errored => Reported::Failed,
            Self::TimedOut | Self::TimeoutError => Reported::TimedOut,
            Self::Skipped | Self::Disabled | Self::NotRun => Reported::Skipped,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Earlier {
    Flaky,
    Rerun,
}

/// One suite's totals: those it declares and those of its cases.
#[derive(Debug, Default)]
struct Totals {
    depth: usize,
    wraps_suites: bool,
    name: String,
    declared_tests: Option<usize>,
    summary_tests: Option<usize>,
    declared_failed: Option<usize>,
    declared_errors: Option<usize>,
    declared_skipped: Option<usize>,
    declared_disabled: Option<usize>,
    tests: usize,
    failed: usize,
    errors: usize,
    skipped: usize,
    disabled: usize,
}

impl Doc {
    fn read(mut self, xml: &str) -> Result<Vec<CaseResult>, String> {
        let mut reader = Reader::from_str(xml);
        loop {
            let event = reader
                .read_event()
                .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
            if matches!(event, Event::Eof) {
                return self.finish();
            }
            self.event(event)?;
        }
    }

    /// The case that `e` opens, named as this report names its cases.
    fn testcase(&self, e: &BytesStart<'_>) -> Result<CaseResult, String> {
        let mut case = testcase(e)?;
        if self.by_suite {
            let suites = self.suites.iter().filter(|suite| !suite.wraps_suites);
            let mut names = suites.map(|suite| suite.name.clone());
            let Some(file) = names.next() else {
                return Ok(case);
            };
            let names: Vec<_> = names.chain(attr(e, "name")?).collect();
            case.id = CaseId(format!("{file} {}", names.join(" > ")));
        }
        Ok(case)
    }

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
            // Node writes its total in the footer instead of a tests attribute.
            // A lost top-level case would otherwise leave no mismatch in a named suite.
            Event::Comment(t) if self.depth == 1 => {
                if let Some(root) = self.suites.last_mut().filter(|s| s.wraps_suites)
                    && let Some(number) = t.as_ref().trim().strip_prefix("tests ")
                    && let Ok(count) = number.parse()
                {
                    root.summary_tests = Some(count);
                }
            }
            Event::Text(t) => self.text(&t.xml10_content())?,
            Event::CData(t) => self.text(&t.xml10_content())?,
            Event::GeneralRef(r) => self.text(&unescape(&format!("&{};", r.into_inner()))?)?,
            Event::End(e) => {
                self.depth -= 1;
                if self.depth == 0 {
                    self.closed = true;
                }
                self.end(e.name().as_ref())?;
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
        let depth = self.depth + usize::from(empty);
        for attribute in e.attributes() {
            let attribute = attribute.map_err(|err| err.to_string())?;
            unescape(&attribute.value)?;
        }
        if self.open.is_some() && depth == self.case_depth + 1 && !case_child(name) {
            return Err(format!("unknown testcase element <{name}>"));
        }
        match name {
            "testsuite" | "testsuites" => {
                if depth != 1 && !self.in_suite(depth) {
                    return Err(format!("a <{name}> lies outside the suite tree"));
                }
                self.suites.push(Totals {
                    depth,
                    wraps_suites: name == "testsuites",
                    ..totals(e)?
                });
            }
            "testcase" => {
                if self.open.is_some() {
                    return Err("a <testcase> starts inside another <testcase>".into());
                }
                if !self.in_suite(depth) {
                    return Err(
                        "a <testcase> must be a direct child of <testsuite> or <testsuites>".into(),
                    );
                }
                let case = self.testcase(e)?;
                self.parts.clear();
                self.messages.clear();
                self.case_depth = depth;
                self.earlier_kind = None;
                self.kind = declared_kind(e, "status")?;
                if let Some(result) = declared_kind(e, "result")? {
                    self.set_kind(result)?;
                }
                if empty {
                    self.close_case(case)?;
                } else {
                    self.open = Some(case);
                }
            }
            "failure" | "error" => {
                self.require_case_child(name, depth)?;
                let late = |of: String| of.contains("timeout") || of == "timedout";
                let kind = if attr(e, "type")?.is_some_and(late) {
                    if name == "error" {
                        Kind::TimeoutError
                    } else {
                        Kind::TimedOut
                    }
                } else if name == "failure" {
                    Kind::Failed
                } else {
                    Kind::Errored
                };
                self.set_kind(kind)?;
                if let Some(message) = attr(e, "message")?
                    && !message.is_empty()
                    && !self.messages.contains(&message)
                {
                    self.messages.push(message);
                }
                self.part = (!empty).then(String::new);
            }
            "flakyFailure" | "flakyError" | "rerunFailure" | "rerunError" => {
                let time = time_of(e)?;
                self.require_case_child(name, depth)?;
                if let Some(case) = self.open.as_mut() {
                    case.earlier.push(time);
                }
                let earlier = if name.starts_with("flaky") {
                    Earlier::Flaky
                } else {
                    Earlier::Rerun
                };
                if self
                    .earlier_kind
                    .is_some_and(|previous| previous != earlier)
                {
                    return Err("a testcase has both flaky and rerun attempts".into());
                }
                self.earlier_kind = Some(earlier);
            }
            "properties" if self.open.is_some() && depth == self.case_depth + 1 => {
                self.case_properties = !empty;
            }
            "property" if self.case_properties && depth == self.case_depth + 2 => {
                self.retry_property(e)?;
            }
            "passed" | "skipped" | "disabled" | "notrun" | "not-run" | "not_run" => {
                self.require_case_child(name, depth)?;
                let kind = match name {
                    "passed" => Kind::Passed,
                    "skipped" => Kind::Skipped,
                    "disabled" => Kind::Disabled,
                    _ => Kind::NotRun,
                };
                self.set_kind(kind)?;
            }
            "system-out" | "system-err" if self.open.is_some() && depth == self.case_depth + 1 => {
                self.part = (!empty).then(String::new);
            }
            _ => {}
        }
        Ok(())
    }

    fn retry_property(&mut self, e: &BytesStart<'_>) -> Result<(), String> {
        let case = self.open.as_mut().expect("inside testcase properties");
        match attr(e, "name")?.as_deref() {
            Some("fastgate.retries") => {
                let count = attr(e, "value")?
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|&n| n <= MAX_RETRIES)
                    .ok_or("a testcase has an invalid fastgate.retries count")?;
                if case.retries.replace(count).is_some() {
                    return Err("a testcase has more than one fastgate.retries property".into());
                }
            }
            Some("fastgate.retry-count-unknown") => {
                if case.retry_count_unknown || attr(e, "value")?.as_deref() != Some("true") {
                    return Err(
                        "a testcase has an invalid fastgate.retry-count-unknown marker".into(),
                    );
                }
                case.retry_count_unknown = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_retries(&mut self, case: &mut CaseResult) -> Result<(), String> {
        let earlier = case.earlier.len();
        if case.retry_count_unknown && (earlier > 0 || case.retries.is_some()) {
            return Err("a testcase reports its retry count as both known and unknown".into());
        }
        let count = case.retries.unwrap_or(earlier);
        if earlier > 0 && count != earlier {
            return Err("a testcase's retry count differs from its earlier attempts".into());
        }
        if count > MAX_RETRIES - self.total_retries {
            return Err("the report contains too many retry attempts".into());
        }
        self.total_retries += count;
        case.earlier.resize(count, None);
        if count > 0 {
            case.retries = Some(count);
        }
        Ok(())
    }

    fn set_kind(&mut self, kind: Kind) -> Result<(), String> {
        match self.kind {
            Some(old) if old.reported() != kind.reported() => {
                // A timeout is a more precise failure, and some producers mark the same
                // failed case as timed out in its detail element.
                if matches!(
                    (old, kind),
                    (
                        Kind::Failed | Kind::Errored,
                        Kind::TimedOut | Kind::TimeoutError
                    )
                ) {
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
    fn close_case(&mut self, mut case: CaseResult) -> Result<(), String> {
        let kind = self.kind.take().unwrap_or(Kind::Passed);
        case.reported = kind.reported();
        if !self.messages.is_empty() {
            case.message = Some(self.messages.join("\n"));
        }
        let failed = matches!(case.reported, Reported::Failed | Reported::TimedOut);
        if matches!(self.earlier_kind, Some(Earlier::Rerun)) && !failed
            || matches!(self.earlier_kind, Some(Earlier::Flaky))
                && case.reported != Reported::Passed
        {
            return Err(format!(
                "case `{}` has attempts inconsistent with its final outcome",
                case.id
            ));
        }
        self.finish_retries(&mut case)?;
        for s in &mut self.suites {
            s.tests += 1;
            match kind {
                Kind::Passed => {}
                Kind::Failed | Kind::TimedOut => s.failed += 1,
                Kind::Errored | Kind::TimeoutError => s.errors += 1,
                Kind::Skipped => s.skipped += 1,
                Kind::Disabled | Kind::NotRun => s.disabled += 1,
            }
        }
        self.cases.push(case);
        Ok(())
    }

    /// A suite ends: the totals it declares must be those of its cases, because a suite that
    /// counts a failure no case shows has lost that case.
    fn close_suite(&mut self) -> Result<(), String> {
        let Some(t) = self.suites.pop() else {
            return Ok(());
        };
        for (what, declared, held) in [
            ("cases", t.declared_tests, t.tests),
            ("cases", t.summary_tests, t.tests),
            ("failed cases", t.declared_failed, t.failed),
            ("errored cases", t.declared_errors, t.errors),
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

    fn in_suite(&self, depth: usize) -> bool {
        self.suites
            .last()
            .is_some_and(|suite| suite.depth + 1 == depth)
    }

    fn require_case_child(&self, element: &str, depth: usize) -> Result<(), String> {
        if self.open.is_some() && depth == self.case_depth + 1 {
            Ok(())
        } else {
            Err(format!(
                "a <{element}> lies outside any direct testcase detail"
            ))
        }
    }

    fn text(&mut self, text: &str) -> Result<(), String> {
        if self.depth == 0 && !text.trim().is_empty() {
            return Err("text outside the JUnit root element".into());
        }
        if let Some(part) = self.part.as_mut() {
            part.push_str(text);
        }
        Ok(())
    }

    /// Ends an element. A failure's or an output's whole text joins the case's output, unless the
    /// output already holds that whole text, as when a runner writes the same output twice.
    fn end(&mut self, name: &str) -> Result<(), String> {
        match name {
            "properties" if self.open.is_some() && self.depth == self.case_depth => {
                self.case_properties = false;
            }
            "testcase" => {
                if let Some(c) = self.open.take() {
                    self.close_case(c)?;
                }
            }
            "failure" | "error" | "system-out" | "system-err"
                if self.open.is_some() && self.depth == self.case_depth =>
            {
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
        Ok(())
    }
}

fn case_child(name: &str) -> bool {
    matches!(
        name,
        "testcase"
            | "passed"
            | "failure"
            | "error"
            | "skipped"
            | "disabled"
            | "notrun"
            | "not-run"
            | "not_run"
            | "system-out"
            | "system-err"
            | "flakyFailure"
            | "flakyError"
            | "rerunFailure"
            | "rerunError"
            | "properties"
            | "property"
    )
}

fn is_suite(name: &str) -> bool {
    name == "testsuite" || name == "testsuites"
}

mod file;
#[cfg(test)]
mod tests;
