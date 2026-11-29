//! Reading a JUnit XML report into case results, because most runners can write one. A case's ID is
//! its `classname`, a space, and its `name`, which for nextest is the test program and the test.
//!
//! The reader is strict, because a report is evidence: the root must be `<testsuites>` or
//! `<testsuite>`, the document must close it, a `<testcase>` must have a name, and when the root
//! counts its cases with `tests`, the count must match. An empty file, an HTML page or a cut-off
//! report is an error, never an empty list of cases.
//!
//! A runner that retries writes each earlier failed attempt as a `flakyFailure`, `flakyError`,
//! `rerunFailure` or `rerunError` inside the case; each is kept as an earlier attempt.

use crate::case::{CaseId, CaseResult, Reported};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::time::Duration;

/// The cases in the report a runner wrote at `path`: `None` when it wrote none, an error when the
/// file cannot be read or is not a whole JUnit document. The file is then rewritten through `mask`,
/// because a report kept in the run's folder holds raw test output, secrets included.
pub fn read_kept(
    path: &std::path::Path,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    let xml = match std::fs::read_to_string(path) {
        Ok(xml) => xml,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let cases = parse(&xml)?;
    std::fs::write(path, mask(&xml))
        .map_err(|e| format!("it could not be rewritten masked: {e}"))?;
    Ok(Some(cases))
}

/// The cases in a JUnit document, or why it could not be read.
pub fn parse(xml: &str) -> Result<Vec<CaseResult>, String> {
    let mut reader = Reader::from_str(xml);
    let mut doc = Doc::default();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
        match event {
            Event::Start(e) => {
                doc.root(&e)?;
                doc.depth += 1;
                doc.start(&e, false)?;
            }
            Event::Empty(e) => {
                doc.root(&e)?;
                doc.start(&e, true)?;
                if doc.depth == 0 {
                    doc.closed = true;
                }
            }
            Event::Text(t) => doc.text(&t.xml10_content()),
            Event::CData(t) => doc.text(&t.xml10_content()),
            Event::GeneralRef(r) => doc.text(&unescape(&format!("&{};", r.into_inner()))),
            Event::End(e) => {
                doc.depth -= 1;
                if doc.depth == 0 {
                    doc.closed = true;
                }
                doc.end(e.name().as_ref());
            }
            Event::Eof => break,
            _ => {}
        }
    }
    match (doc.seen_root, doc.closed) {
        (false, _) => Err("the document has no root element".into()),
        (true, false) => Err("the document ends before its root element closes".into()),
        (true, true) => match doc.count {
            Some(n) if n != doc.cases.len() => Err(format!(
                "the root says {n} cases but the report holds {}",
                doc.cases.len()
            )),
            _ => Ok(doc.cases),
        },
    }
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
    /// The root's own `tests` count, when it gives one.
    count: Option<usize>,
}

impl Doc {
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
            self.count = match attr(e, "tests")? {
                Some(n) => Some(
                    n.trim()
                        .parse()
                        .map_err(|_| format!("the root's `tests` is `{n}`, not a count"))?,
                ),
                None => None,
            };
        }
        Ok(())
    }

    fn start(&mut self, e: &BytesStart<'_>, empty: bool) -> Result<(), String> {
        match e.name().as_ref() {
            "testcase" => {
                let case = testcase(e)?;
                if empty {
                    self.cases.push(case);
                } else {
                    self.open = Some(case);
                }
            }
            "failure" | "error" => {
                if let Some(c) = self.open.as_mut() {
                    let kind = attr(e, "type")?.unwrap_or_default();
                    c.reported = if kind.contains("timeout") {
                        Reported::TimedOut
                    } else {
                        Reported::Failed
                    };
                    c.message = attr(e, "message")?;
                }
                self.part = (!empty).then(String::new);
            }
            "flakyFailure" | "flakyError" | "rerunFailure" | "rerunError" => {
                if let Some(c) = self.open.as_mut() {
                    let time = match attr(e, "time")? {
                        Some(t) => Some(seconds(&t)?),
                        None => None,
                    };
                    c.earlier.push(time);
                }
            }
            "skipped" => {
                if let Some(c) = self.open.as_mut() {
                    c.reported = Reported::Skipped;
                }
            }
            "system-out" | "system-err" => self.part = (!empty).then(String::new),
            _ => {}
        }
        Ok(())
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
            "testcase" => self.cases.extend(self.open.take()),
            "failure" | "error" | "system-out" | "system-err" => {
                let part = self.part.take().unwrap_or_default();
                if let Some(c) = self.open.as_mut()
                    && !part.trim().is_empty()
                    && !c.output.contains(part.trim())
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

fn testcase(e: &BytesStart<'_>) -> Result<CaseResult, String> {
    let name = attr(e, "name")?.ok_or("a <testcase> has no name")?;
    let id = match attr(e, "classname")? {
        Some(class) if !class.is_empty() => format!("{class} {name}"),
        _ => name,
    };
    let duration = match attr(e, "time")? {
        Some(t) => Some(seconds(&t)?),
        None => None,
    };
    Ok(CaseResult::new(CaseId(id), Reported::Passed, duration))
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

#[cfg(test)]
mod tests {
    use super::*;

    const NEXTEST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="4" failures="2">
  <testsuite name="probe" tests="4">
    <testcase name="tests::fast" classname="probe" time="0.003"/>
    <testcase name="tests::fails" classname="probe" time="0.004">
      <failure message="thread &apos;tests::fails&apos; panicked at src/lib.rs:5:26" type="test failure with exit code 101">assertion `left == right` failed: one &lt; two</failure>
      <system-out>running 1 test</system-out>
    </testcase>
    <testcase name="tests::slow" classname="probe" time="3.001">
      <failure type="test timeout">timed out</failure>
    </testcase>
    <testcase name="tests::skip" classname="probe"><skipped/></testcase>
  </testsuite>
</testsuites>"#;

    #[test]
    fn nextest_junit_reads_into_cases() {
        let cases = parse(NEXTEST).expect("parses");
        assert_eq!(cases.len(), 4);
        assert_eq!(cases[0].id.0, "probe tests::fast");
        assert_eq!(cases[0].reported, Reported::Passed);
        assert_eq!(cases[0].duration, Some(Duration::from_millis(3)));
        assert_eq!(cases[1].reported, Reported::Failed);
        assert_eq!(
            cases[1].message.as_deref(),
            Some("thread 'tests::fails' panicked at src/lib.rs:5:26")
        );
        assert!(cases[1].output.contains("one < two"), "{}", cases[1].output);
        assert!(cases[1].output.contains("running 1 test"));
        assert_eq!(cases[2].reported, Reported::TimedOut);
        assert_eq!(cases[3].reported, Reported::Skipped);
    }

    #[test]
    fn repeated_text_inside_one_failure_is_kept() {
        let xml = r#"<testsuite><testcase name="a"><failure>left: &quot;abc&quot; but expected &lt;foo&gt; got &lt;foo&gt;</failure></testcase></testsuite>"#;
        let cases = parse(xml).expect("parses");
        assert_eq!(
            cases[0].output,
            "left: \"abc\" but expected <foo> got <foo>"
        );
    }

    #[test]
    fn an_empty_or_foreign_or_cut_document_is_not_a_report() {
        for doc in [
            "",
            "  \n",
            "<html/>",
            "<html><body/></html>",
            "<testsuites>",
            "<testsuite/><x/>",
        ] {
            assert!(parse(doc).is_err(), "{doc:?} was read as a report");
        }
        assert_eq!(parse("<testsuites/>").expect("an empty report").len(), 0);
    }

    #[test]
    fn a_broken_report_is_an_error() {
        assert!(parse("<testsuite><testcase classname=\"x\"/></testsuite>").is_err());
        assert!(parse("<testsuite><testcase name=\"a\" time=\"soon\"/></testsuite>").is_err());
        assert!(parse("<testsuite><testcase name=\"a\"></testsuite>").is_err());
    }

    #[test]
    fn earlier_attempts_of_a_retried_case_are_kept() {
        let xml = r#"<testsuites tests="2"><testsuite name="s">
<testcase name="flaky" classname="s" time="0.2"><flakyFailure time="0.5" message="m">boom</flakyFailure><flakyFailure/></testcase>
<testcase name="bad" classname="s" time="0.1"><failure>no</failure><rerunFailure time="0.3">no</rerunFailure></testcase>
</testsuite></testsuites>"#;
        let cases = parse(xml).expect("parses");
        assert_eq!(cases[0].reported, Reported::Passed);
        assert_eq!(cases[0].earlier, [Some(Duration::from_millis(500)), None]);
        assert_eq!(cases[1].reported, Reported::Failed);
        assert_eq!(cases[1].earlier, [Some(Duration::from_millis(300))]);
    }

    #[test]
    fn a_report_whose_count_disagrees_with_its_cases_is_an_error() {
        let two =
            r#"<testsuites tests="2"><testsuite><testcase name="a"/></testsuite></testsuites>"#;
        assert!(parse(two).expect_err("short").contains("says 2"));
        let odd = r#"<testsuite tests="many"><testcase name="a"/></testsuite>"#;
        assert!(parse(odd).is_err());
        let one = r#"<testsuite tests="1"><testcase name="a"/></testsuite>"#;
        assert_eq!(parse(one).expect("parses").len(), 1);
    }
}
