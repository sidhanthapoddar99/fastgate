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
use std::path::Path;
use std::time::Duration;

/// The cases in the report a runner wrote at `path`: `None` when it wrote none, an error when the
/// file is not the runner's own, cannot be read, or is not a whole JUnit document. The file is then
/// replaced by its text through `mask`, a report or not, because a file kept in the run's folder
/// holds raw test output, secrets included.
pub fn read_kept(
    path: &Path,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    let Some(xml) = read_own(path)? else {
        return Ok(None);
    };
    let parsed = parse(&xml);
    replace(path, &mask(&xml)).map_err(|e| format!("it could not be replaced masked: {e}"))?;
    parsed.map(Some)
}

/// The text of the regular file at `path`, `None` when there is none. A link, anything that is not
/// a regular file, and a file of another owner than the folder it lies in are refused before a
/// byte is read: the folder is the run's own, so only the runner can have put a file of its owner
/// there, and nothing outside it is ever read or replaced through a name in it.
fn read_own(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let folder = path
        .parent()
        .ok_or_else(|| format!("{} has no folder", path.display()))?;
    let owner = std::fs::metadata(folder)
        .map_err(|e| format!("{} could not be looked at: {e}", folder.display()))?
        .uid();
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(format!(
                "{} is a link, not a report the runner wrote",
                path.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.uid() != owner {
        return Err(format!(
            "{} belongs to another user than its folder",
            path.display()
        ));
    }
    let mut xml = String::new();
    file.read_to_string(&mut xml)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(xml))
}

/// Puts `text` at `path` by a new file renamed over the old name, so the name is replaced, never
/// written through.
fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let fresh = path.with_extension("masked.tmp");
    let _ = std::fs::remove_file(&fresh);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&fresh)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&fresh, path)
}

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
    /// The root's own `tests` count, when it gives one.
    count: Option<usize>,
    /// The whole texts of the open case's output elements so far.
    parts: Vec<String>,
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
            (true, true) => match self.count {
                Some(n) if n != self.cases.len() => Err(format!(
                    "the root says {n} cases but the report holds {}",
                    self.cases.len()
                )),
                _ => Ok(self.cases),
            },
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
        let name = e.name();
        let name: &str = name.as_ref();
        match name {
            "testcase" => {
                if self.open.is_some() {
                    return Err("a <testcase> starts inside another <testcase>".into());
                }
                let case = testcase(e)?;
                self.parts.clear();
                if empty {
                    self.cases.push(case);
                } else {
                    self.open = Some(case);
                }
            }
            "failure" | "error" => {
                let c = self.case_of(name)?;
                if c.reported == Reported::Skipped {
                    return Err(format!("case `{}` is both skipped and failed", c.id));
                }
                let kind = attr(e, "type")?.unwrap_or_default();
                if kind.contains("timeout") {
                    c.reported = Reported::TimedOut;
                } else if c.reported != Reported::TimedOut {
                    c.reported = Reported::Failed;
                }
                c.message = c.message.take().or(attr(e, "message")?);
                self.part = (!empty).then(String::new);
            }
            "flakyFailure" | "flakyError" | "rerunFailure" | "rerunError" => {
                let time = time_of(e)?;
                self.case_of(name)?.earlier.push(time);
            }
            "skipped" => {
                let c = self.case_of(name)?;
                if !matches!(c.reported, Reported::Passed | Reported::Skipped) {
                    return Err(format!("case `{}` is both failed and skipped", c.id));
                }
                c.reported = Reported::Skipped;
            }
            "system-out" | "system-err" => self.part = (!empty).then(String::new),
            _ => {}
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
            "testcase" => self.cases.extend(self.open.take()),
            "failure" | "error" | "system-out" | "system-err" => {
                let part = self.part.take().unwrap_or_default();
                // Only an element whose whole text was already kept is left out, as when a
                // runner writes the same output twice; text that merely occurs inside another
                // element is its own.
                let repeated = self.parts.iter().any(|p| p.trim() == part.trim());
                if !repeated && !part.trim().is_empty() {
                    self.parts.push(part.clone());
                }
                if let Some(c) = self.open.as_mut()
                    && !part.trim().is_empty()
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

#[cfg(test)]
mod tests;
