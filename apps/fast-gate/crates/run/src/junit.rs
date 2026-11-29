//! Reading a JUnit XML report into case results, because most runners can write one. A case's ID is
//! its `classname`, a space, and its `name`, which for nextest is the test program and the test.

use crate::case::{CaseId, CaseResult, Reported};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::time::Duration;

/// The cases in a JUnit document, or why it could not be read. A `<testcase>` without a `name`
/// is an error, because a result that cannot be matched to a case proves nothing.
pub fn parse(xml: &str) -> Result<Vec<CaseResult>, String> {
    let mut reader = Reader::from_str(xml);
    let mut cases = Vec::new();
    let mut open: Option<CaseResult> = None;
    let mut text_into: Option<Part> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
        match event {
            Event::Start(e) => start(&e, false, &mut open, &mut text_into, &mut cases)?,
            Event::Empty(e) => start(&e, true, &mut open, &mut text_into, &mut cases)?,
            Event::Text(t) => add_text(&mut open, text_into, &t.xml10_content()),
            Event::CData(t) => add_text(&mut open, text_into, &t.xml10_content()),
            Event::GeneralRef(r) => {
                let name = r.into_inner();
                add_text(&mut open, text_into, &unescape(&format!("&{name};")));
            }
            Event::End(e) => match e.name().as_ref() {
                "testcase" => cases.extend(open.take()),
                "failure" | "error" | "system-out" | "system-err" => text_into = None,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(cases)
}

/// Where text inside a `<testcase>` goes.
#[derive(Debug, Clone, Copy)]
enum Part {
    Output,
}

fn start(
    e: &BytesStart<'_>,
    empty: bool,
    open: &mut Option<CaseResult>,
    text_into: &mut Option<Part>,
    cases: &mut Vec<CaseResult>,
) -> Result<(), String> {
    match e.name().as_ref() {
        "testcase" => {
            let case = testcase(e)?;
            if empty {
                cases.push(case);
            } else {
                *open = Some(case);
            }
        }
        "failure" | "error" => {
            if let Some(c) = open.as_mut() {
                let kind = attr(e, "type")?.unwrap_or_default();
                c.reported = if kind.contains("timeout") {
                    Reported::TimedOut
                } else {
                    Reported::Failed
                };
                c.message = attr(e, "message")?;
            }
            *text_into = (!empty).then_some(Part::Output);
        }
        "skipped" => {
            if let Some(c) = open.as_mut() {
                c.reported = Reported::Skipped;
            }
        }
        "system-out" | "system-err" => *text_into = (!empty).then_some(Part::Output),
        _ => {}
    }
    Ok(())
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

fn add_text(open: &mut Option<CaseResult>, into: Option<Part>, text: &str) {
    if let (Some(c), Some(Part::Output)) = (open.as_mut(), into)
        && !c.output.contains(text.trim())
    {
        c.output.push_str(text);
    }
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
    fn a_broken_report_is_an_error() {
        assert!(parse("<testsuite><testcase classname=\"x\"/></testsuite>").is_err());
        assert!(parse("<testsuite><testcase name=\"a\" time=\"soon\"/></testsuite>").is_err());
        assert!(parse("<testsuite><testcase name=\"a\"></testsuite>").is_err());
    }
}
