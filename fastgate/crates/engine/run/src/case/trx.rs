//! Reading a TRX report, the XML that `dotnet test` and the .NET test tools write for each test
//! module.
//!
//! The reader is strict, because a report is evidence: the root must be a closed `<TestRun>`, each
//! result must name the test it belongs to, and there must be no fewer results than the report
//! counts. An outcome that is not known is a failure.

use super::junit::attributes::{attr, unescape};
use super::{CaseId, CaseResult, Reported};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use std::time::Duration;

/// What one report holds.
#[derive(Debug, Default)]
pub struct TestRun {
    pub tests: Vec<Test>,
    /// Errors the test tool met while it ran. One may only repeat that a test failed.
    pub errors: Vec<String>,
}

/// One test's result, with the place the report gives it.
#[derive(Debug)]
pub struct Test {
    /// The module that holds the test, as a path to its file.
    pub module: String,
    /// The class with its namespace.
    pub class: String,
    /// Named as the test tool shows the test, without its module.
    pub result: CaseResult,
}

/// The results in a TRX document, or why it could not be read.
pub fn parse(xml: &str) -> Result<TestRun, String> {
    let mut doc = Doc::default();
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}'));
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
        match event {
            Event::Start(e) => {
                doc.start(&e)?;
                doc.open.push(name(&e)?);
            }
            Event::Empty(e) => {
                doc.start(&e)?;
                doc.end(&name(&e)?);
            }
            Event::End(_) => {
                let closed = doc.open.pop().ok_or("it closes more than it opens")?;
                doc.end(&closed);
            }
            Event::Text(t) => doc.text.push_str(&t.xml10_content()),
            Event::CData(t) => doc.text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                let text = unescape(&format!("&{};", r.into_inner()))?;
                doc.text.push_str(&text);
            }
            Event::Eof => return doc.finish(),
            _ => {}
        }
    }
}

/// An element's name without its namespace prefix.
fn name(e: &BytesStart<'_>) -> Result<String, String> {
    let name = e.name();
    let name: &str = name.as_ref();
    Ok(name.rsplit(':').next().unwrap_or(name).to_owned())
}

/// The reader's state.
#[derive(Default)]
struct Doc {
    /// The elements that are open, outermost first.
    open: Vec<String>,
    /// The text since the last element began or ended.
    text: String,
    /// Each result with the ID of its test, which the report defines further down.
    results: Vec<(String, CaseResult)>,
    /// The module and the class of a test, by its ID.
    places: HashMap<String, (String, String)>,
    /// The test whose definition is open.
    defined: String,
    /// The results inside other results. A test with several data rows may hold its rows so.
    inner: usize,
    /// How many results the report says it holds.
    total: usize,
    error: bool,
    errors: Vec<String>,
    closed: bool,
}

impl Doc {
    fn start(&mut self, e: &BytesStart<'_>) -> Result<(), String> {
        self.text.clear();
        let name = name(e)?;
        if self.open.is_empty() && (name != "TestRun" || self.closed) {
            return Err(format!("`<{name}>` is no TRX report"));
        }
        let must = |key: &str| attr(e, key)?.ok_or(format!("a `<{name}>` has no `{key}`"));
        match name.as_str() {
            _ if name.ends_with("TestResult") => {
                if self.results_open() > 0 {
                    self.inner += 1;
                } else {
                    self.results.push((must("testId")?, result(e)?));
                }
            }
            "UnitTest" => self.defined = must("id")?,
            "TestMethod" => {
                let place = (must("codeBase")?, class(&must("className")?).to_owned());
                self.places.insert(self.defined.clone(), place);
            }
            "Counters" => {
                let total = must("total")?;
                let count = total.trim().parse();
                self.total = count.map_err(|_| format!("its total is `{total}`, not a count"))?;
            }
            "RunInfo" => self.error = attr(e, "outcome")?.as_deref() == Some("Error"),
            _ => {}
        }
        Ok(())
    }

    /// How many results are open, one inside another.
    fn results_open(&self) -> usize {
        let results = |name: &&String| name.ends_with("TestResult");
        self.open.iter().filter(results).count()
    }

    /// Takes what stood in the element `name`, which is closed now.
    fn end(&mut self, name: &str) {
        let text = std::mem::take(&mut self.text);
        self.closed |= self.open.is_empty();
        if self.results_open() == 1 {
            let Some((_, row)) = self.results.last_mut() else {
                return;
            };
            match name {
                "Message" if row.reported != Reported::Passed => tell(row, &text),
                "StackTrace" | "StdOut" | "StdErr" if row.reported != Reported::Passed => {
                    add(&mut row.output, &text);
                }
                _ => {}
            }
        } else if name == "Text" && self.error && self.open.iter().any(|name| name == "RunInfo") {
            self.errors.push(text.trim().to_owned());
        }
    }

    fn finish(self) -> Result<TestRun, String> {
        if !self.closed {
            return Err("it is cut off".to_owned());
        }
        let found = self.results.len() + self.inner;
        if found < self.total {
            return Err(format!(
                "it counts {} results and holds {found}",
                self.total
            ));
        }
        let mut tests = Vec::new();
        for (id, result) in self.results {
            let Some((module, class)) = self.places.get(&id) else {
                return Err(format!("it does not say where the test `{}` is", result.id));
            };
            tests.push(Test {
                module: module.clone(),
                class: class.clone(),
                result,
            });
        }
        Ok(TestRun {
            tests,
            errors: self.errors,
        })
    }
}

fn result(e: &BytesStart<'_>) -> Result<CaseResult, String> {
    let name = attr(e, "testName")?
        .filter(|name| !name.trim().is_empty())
        .ok_or("a result has no test name")?;
    let outcome = attr(e, "outcome")?.unwrap_or_default();
    let reported = match outcome.as_str() {
        "Passed" => Reported::Passed,
        "Timeout" => Reported::TimedOut,
        "NotExecuted" => Reported::Skipped,
        _ => Reported::Failed,
    };
    let duration = attr(e, "duration")?.map(|text| time(&text)).transpose()?;
    let mut row = CaseResult::new(CaseId(name), reported, duration);
    // The format has no place for a second try, so a tool that tries again says it elsewhere.
    row.retries = Some(0);
    if reported == Reported::Failed && outcome != "Failed" {
        row.message = Some(format!("its outcome is `{outcome}`"));
    }
    Ok(row)
}

/// A .NET time span, `[days.]hours:minutes:seconds`.
fn time(text: &str) -> Result<Duration, String> {
    let wrong = || format!("`{text}` is not a duration");
    let mut parts = text.trim().splitn(3, ':');
    let mut part = || parts.next().ok_or_else(wrong);
    let (hours, minutes, seconds) = (part()?, part()?, part()?);
    let (days, hours) = hours.split_once('.').unwrap_or(("0", hours));
    let whole = |text: &str| text.parse::<u32>().map(f64::from).map_err(|_| wrong());
    let minutes = (whole(days)? * 24.0 + whole(hours)?) * 60.0 + whole(minutes)?;
    let seconds: f64 = seconds.parse().map_err(|_| wrong())?;
    Duration::try_from_secs_f64(minutes * 60.0 + seconds).map_err(|_| wrong())
}

/// A class without the assembly that some tools write after it. The commas in a generic class's
/// brackets belong to its name.
fn class(name: &str) -> &str {
    let mut depth = 0_i32;
    let end = name.find(|c| {
        depth += i32::from(c == '[') - i32::from(c == ']');
        c == ',' && depth == 0
    });
    end.map_or(name, |end| &name[..end])
}

/// Keeps a failure's words: the first line says what is wrong.
fn tell(row: &mut CaseResult, text: &str) {
    let text = text.trim();
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    if row.message.is_none() && !first.is_empty() {
        row.message = Some(first.trim_end().to_owned());
        add(&mut row.output, rest);
    } else {
        add(&mut row.output, text);
    }
}

fn add(output: &mut String, text: &str) {
    let text = text.trim_end();
    if !text.is_empty() {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(text);
    }
}

#[cfg(test)]
mod tests;
