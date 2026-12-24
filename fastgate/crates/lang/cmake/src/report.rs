//! CTest's JUnit report and the lines it prints while it runs. The report is what is judged.
//!
//! The report calls a test `notrun` in two very different cases: the test asked to be skipped, or
//! CTest could not start it, because its program or a file it needs is missing or its set-up failed.
//! CTest counts the second as a failure, and so does this reader.

use crate::listing::Tests;
use crate::sharing::paths::Place;
use fastgate_run::case::output::Output;
use fastgate_run::{CaseId, CaseResult, Reported};
use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};
use std::collections::BTreeMap;
use std::time::Duration;

/// The most a failed case keeps of what it printed. The log holds the rest.
const OUTPUT_LIMIT: usize = 8 * 1024;

/// One `<testcase>`, as CTest wrote it.
#[derive(Default)]
struct Case {
    name: String,
    status: String,
    time: Option<Duration>,
    /// Why it failed or did not run.
    message: Option<String>,
    output: Output<OUTPUT_LIMIT>,
}

impl Case {
    fn row(self, id: CaseId, place: Option<&Place>) -> Result<CaseResult, String> {
        let message = self.message.as_deref().unwrap_or_default();
        let reported = match (self.status.as_str(), message) {
            ("run", "") => Reported::Passed,
            ("disabled", _) => Reported::Skipped,
            ("notrun", why) if asked_to_skip(why) => Reported::Skipped,
            ("fail", "Timeout") => Reported::TimedOut,
            ("fail" | "notrun", _) => Reported::Failed,
            (status, why) => {
                return Err(format!("test `{}` has status `{status}` {why}", self.name));
            }
        };
        let mut row = CaseResult::new(id, reported, self.time);
        if reported == Reported::Skipped {
            return Ok(row);
        }
        // The runner never lets CTest repeat a test, so each one ran once.
        row.retries = Some(0);
        if reported != Reported::Passed {
            let real = |text: String| place.map_or(text.clone(), |place| place.real(&text));
            row.message = self.message.map(&real);
            (row.output, row.output_bytes_dropped) = self.output.finish();
            row.output = real(row.output);
        }
        Ok(row)
    }
}

/// Whether CTest gives `why` for a test that ended with its own sign for a skip.
fn asked_to_skip(why: &str) -> bool {
    why.starts_with("SKIP_RETURN_CODE=") || why == "SKIP_REGULAR_EXPRESSION_MATCHED"
}

/// The rows of the report `xml` by the case IDs of `tests`. The report holds no folder and no
/// number, so tests of one name are told apart by their order. What they printed names the
/// checkout's own files, also for a build that took them through `place`.
pub(crate) fn rows(
    xml: &str,
    tests: &Tests,
    place: Option<&Place>,
) -> Result<Vec<CaseResult>, String> {
    let named = tests.of_name();
    let cases = cases(xml)?;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for case in &cases {
        *counts.entry(&case.name).or_default() += 1;
    }
    for (name, count) in counts {
        let listed = named.get(name).map_or(0, Vec::len);
        if listed < count || (listed > 1 && listed != count) {
            return Err(format!(
                "it holds {count} tests named `{name}`, and CTest listed {listed}"
            ));
        }
    }
    let mut left = named;
    let ids: Vec<CaseId> = cases
        .iter()
        .filter_map(|case| Some(left.get_mut(case.name.as_str())?.remove(0).clone()))
        .collect();
    cases
        .into_iter()
        .zip(ids)
        .map(|(case, id)| case.row(id, place))
        .collect()
}

/// Every test in the report. A report that was cut off, or that counts other tests than it holds,
/// is an error.
fn cases(xml: &str) -> Result<Vec<Case>, String> {
    let mut reader = Reader::from_str(xml);
    let mut cases: Vec<Case> = Vec::new();
    let mut declared = None;
    let (mut closed, mut in_output) = (false, false);
    loop {
        match reader.read_event().map_err(|why| why.to_string())? {
            Event::Start(tag) | Event::Empty(tag) if tag.name().as_ref() == "testsuite" => {
                declared = attribute(&tag, "tests")?.and_then(|count| count.parse().ok());
            }
            Event::Start(tag) if tag.name().as_ref() == "testcase" => cases.push(started(&tag)?),
            Event::Start(tag) | Event::Empty(tag)
                if matches!(tag.name().as_ref(), "failure" | "skipped" | "error") =>
            {
                let said = attribute(&tag, "message")?.filter(|said| !said.is_empty());
                let case = cases.last_mut().ok_or("a result lies outside every test")?;
                case.message = said.or_else(|| Some("no reason given".into()));
            }
            Event::Start(tag) => in_output = tag.name().as_ref() == "system-out",
            Event::Text(text) if in_output => printed(&mut cases, &text.xml10_content()),
            Event::CData(text) if in_output => printed(&mut cases, &text.xml10_content()),
            Event::GeneralRef(sign) if in_output => {
                let sign = format!("&{};", sign.into_inner());
                printed(&mut cases, &unescape(&sign).map_err(|why| why.to_string())?);
            }
            Event::End(tag) => {
                in_output = false;
                closed |= tag.name().as_ref() == "testsuite";
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !closed || declared != Some(cases.len()) {
        return Err(format!(
            "it was cut off: it counts {declared:?} tests and holds {}",
            cases.len()
        ));
    }
    Ok(cases)
}

fn printed(cases: &mut [Case], text: &str) {
    if let Some(case) = cases.last_mut() {
        case.output.push(text);
    }
}

fn started(tag: &BytesStart<'_>) -> Result<Case, String> {
    let time = attribute(tag, "time")?.and_then(|time| time.parse().ok());
    Ok(Case {
        name: attribute(tag, "name")?.ok_or("a test has no name")?,
        status: attribute(tag, "status")?.unwrap_or_default(),
        time: time.and_then(|time| Duration::try_from_secs_f64(time).ok()),
        ..Case::default()
    })
}

fn attribute(tag: &BytesStart<'_>, key: &str) -> Result<Option<String>, String> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|why| why.to_string())?;
        if attribute.key.as_ref() == key {
            let value = unescape(&attribute.value).map_err(|why| why.to_string())?;
            return Ok(Some(value.into_owned()));
        }
    }
    Ok(None)
}

/// The result in one line CTest prints as a test ends, such as
/// ` 3/15 Test  #1: parse ............   Passed    0.00 sec`. `None` for any other line and for a
/// name that more than one test has. It gives no time, because the line rounds it.
pub(crate) fn line(line: &str, tests: &Tests) -> Option<CaseResult> {
    let (count, rest) = line.split_once(" Test ")?;
    let (done, all) = count.trim().split_once('/')?;
    done.parse::<u32>().ok().and(all.parse::<u32>().ok())?;
    let (number, rest) = rest.trim_start().strip_prefix('#')?.split_once(": ")?;
    number.parse::<u32>().ok()?;
    let (name, ended) = rest.split_once(" ..")?;
    let ended = ended.trim_start_matches('.');
    let reported = if ended.starts_with("***Skipped") || ended.contains("Not Run (Disabled)") {
        Reported::Skipped
    } else if ended.starts_with("***Timeout") {
        Reported::TimedOut
    } else if ended.trim_start().starts_with("Passed") {
        Reported::Passed
    } else {
        Reported::Failed
    };
    Some(CaseResult::new(tests.only(name)?.clone(), reported, None))
}

/// The test that `line` says starts, such as `    Start 3: parse`. `None` for any other line, and
/// for a name that more than one test has.
pub(crate) fn start<'t>(line: &str, tests: &'t Tests) -> Option<&'t CaseId> {
    let rest = line.trim_start().strip_prefix("Start ")?;
    let (number, name) = rest.trim_start().split_once(": ")?;
    number.parse::<u32>().ok()?;
    tests.only(name.trim_end())
}

#[cfg(test)]
mod tests;
