//! The results a test tool writes while it runs, as JSON lines in a file only this run knows.
//!
//! The reporters for pytest, Vitest and Jest all write this one format. A `start` line opens it
//! and an `end` line closes it with the number of lines before it and the number of cases or files
//! the tool planned and did not run. A file that is cut off, shrinks, holds a torn line or a
//! record this reader does not know, reports a case twice or leaves one running is a [`Fault`],
//! and a run with a fault never passes. Extra fields are ignored, so a newer reporter can say more.

use crate::running::Running;
use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telling::Telling;

mod line;
#[cfg(test)]
mod live_tests;
mod telling;
#[cfg(test)]
mod tests;

pub use line::{Case, CaseKey, End, Event, FileEnd, Now, Outcome, Start};

/// The format this reader knows. A reporter raises it when an old reader would misread its lines.
const VERSION: u32 = 1;
/// The longest line. A reporter cuts messages and output far below it.
const LONGEST_LINE: usize = 16 << 20;
const MAX_ATTEMPTS: u32 = 100_000;

/// The variable that names the file to the tool's process. A reporter takes it out of the
/// environment, so a test never sees it.
pub const EVENTS_ENV: &str = "FASTGATE_EVENTS";
/// The variable that names the checkout's real path to the Vitest and Jest reporters, which have
/// no job file. They take it out of the environment too.
pub const ROOT_ENV: &str = "FASTGATE_ROOT";

/// Why a stream proves nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The tool ended, or was stopped, before its `end` line.
    NoEnd,
    /// The tool or its reporter reported these errors.
    Tool(Vec<String>),
    /// The file breaks a rule of the format.
    Bad(String),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEnd => f.write_str("the test tool stopped before it reported its end"),
            Self::Tool(messages) => f.write_str(&messages.join("\n")),
            Self::Bad(why) => write!(f, "the test tool's results cannot be read: {why}"),
        }
    }
}

/// Where a stream stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Empty,
    Running,
    Ended(End),
}

impl Phase {
    fn after(self, event: &Event) -> Result<Self, String> {
        match (self, event) {
            (Self::Empty, Event::Start(start)) if start.v == VERSION => Ok(Self::Running),
            (Self::Empty, Event::Start(start)) => Err(format!("unknown version {}", start.v)),
            (Self::Empty, _) => Err("the first line is not a start".to_owned()),
            (Self::Running, Event::Start(_)) => Err("a second start".to_owned()),
            (Self::Running, Event::End(end)) => Ok(Self::Ended(*end)),
            (Self::Running, _) => Ok(Self::Running),
            (Self::Ended(_), _) => Err("a line after the end".to_owned()),
        }
    }
}

/// Follows one file while the tool writes it.
pub struct Events {
    path: PathBuf,
    file: Option<File>,
    taken: u64,
    /// The start of a line whose end is not written yet.
    partial: Vec<u8>,
    phase: Phase,
    lines: u64,
    open: BTreeSet<CaseKey>,
    ended: HashSet<CaseKey>,
    failed: bool,
    faults: Vec<String>,
    /// The first broken rule. Nothing after it counts, however whole the rest of the file looks.
    broken: Option<String>,
    /// Who else hears which cases run.
    telling: Option<Telling>,
}

impl Events {
    pub fn follow(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            file: None,
            taken: 0,
            partial: Vec::new(),
            phase: Phase::Empty,
            lines: 0,
            open: BTreeSet::new(),
            ended: HashSet::new(),
            failed: false,
            faults: Vec::new(),
            broken: None,
            telling: None,
        }
    }

    /// Tells `running` of each case that starts and ends.
    pub fn telling(mut self, running: &Arc<Running>) -> Self {
        self.telling = Some(Telling::new(running));
        self
    }

    /// Hands over every whole line written since the last call. A file that is not there yet has
    /// no lines. After a fault every later call gives the same fault.
    pub fn more(&mut self, sink: &mut dyn FnMut(Event)) -> Result<(), Fault> {
        if self.broken.is_none() {
            self.broken = self.take(sink).err();
        }
        self.broken
            .clone()
            .map_or(Ok(()), |why| Err(Fault::Bad(why)))
    }

    fn take(&mut self, sink: &mut dyn FnMut(Event)) -> Result<(), String> {
        let mut chunk = vec![0; 1 << 16];
        loop {
            let got = self.read(&mut chunk)?;
            if got == 0 {
                return Ok(());
            }
            for piece in chunk[..got].split_inclusive(|byte| *byte == b'\n') {
                self.partial.extend_from_slice(piece);
                if self.partial.last() == Some(&b'\n') {
                    let line = std::mem::take(&mut self.partial);
                    let event = self.line(&line)?;
                    sink(event);
                } else if self.partial.len() > LONGEST_LINE {
                    return Err(format!("line {} is too long", self.lines + 1));
                }
            }
        }
    }

    /// Reads what is left once the tool has ended, and says whether the whole stream is evidence.
    pub fn finish(&mut self, sink: &mut dyn FnMut(Event)) -> Result<End, Fault> {
        self.more(sink)?;
        if !self.partial.is_empty() {
            return Err(Fault::Bad(format!("line {} is cut off", self.lines + 1)));
        }
        if !self.faults.is_empty() {
            return Err(Fault::Tool(self.faults.clone()));
        }
        let Phase::Ended(end) = self.phase else {
            return Err(Fault::NoEnd);
        };
        if end.lines != self.lines - 1 {
            let (said, read) = (end.lines, self.lines - 1);
            return Err(Fault::Bad(format!("it has {read} lines and says {said}")));
        }
        // A tool that stops at its first failure leaves cases behind. Without a failure, something
        // ended the run early, and the cases that ran prove nothing about the others.
        let open = self.open.first().map(CaseKey::id);
        if end.left > 0 && !self.failed {
            let left = end.left;
            let early = "the test tool stopped early";
            return Err(Fault::Tool(vec![match open {
                Some(case) => format!(
                    "{early}, in {case}: {left} planned cases or files did not run to their end"
                ),
                None => format!("{early}: {left} planned cases or files did not run"),
            }]));
        }
        if let Some(case) = open {
            return Err(Fault::Bad(format!("{case} never ended")));
        }
        Ok(end)
    }

    /// The cases that started and have not ended: after a crash, the ones that may have caused it.
    pub fn running(&self) -> impl Iterator<Item = &CaseKey> {
        self.open.iter()
    }

    fn read(&mut self, chunk: &mut [u8]) -> Result<usize, String> {
        let file = match &mut self.file {
            Some(file) => file,
            None => match File::open(&self.path) {
                Ok(file) => self.file.insert(file),
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
                Err(e) => return Err(e.to_string()),
            },
        };
        if file.metadata().map_err(|e| e.to_string())?.len() < self.taken {
            return Err("the file shrank while it was read".to_owned());
        }
        let got = file.read(chunk).map_err(|e| e.to_string())?;
        self.taken += got as u64;
        Ok(got)
    }

    fn line(&mut self, line: &[u8]) -> Result<Event, String> {
        self.lines += 1;
        let at = |why: String| format!("line {}: {why}", self.lines);
        let event: Event = serde_json::from_slice(line).map_err(|e| at(e.to_string()))?;
        self.phase = self.phase.after(&event).map_err(at)?;
        if let Some(telling) = &mut self.telling {
            telling.hear(&event);
        }
        match &event {
            Event::Begin(key) => {
                self.open.insert(key.clone());
            }
            Event::Case(case) => {
                self.open.remove(&case.key);
                self.failed |= case.outcome == Outcome::Failed;
                if !self.ended.insert(case.key.clone()) {
                    return Err(at(format!("{} ended twice", case.key.id())));
                }
                if case.attempts.is_some_and(|n| n == 0 || n > MAX_ATTEMPTS) {
                    return Err(at("an impossible number of attempts".to_owned()));
                }
            }
            Event::Fault { message } => self.faults.push(message.clone()),
            _ => {}
        }
        Ok(event)
    }
}

/// Every event of a finished file, up to its fault when it has one.
pub fn read(path: &Path) -> (Vec<Event>, Result<End, Fault>) {
    let mut events = Vec::new();
    let end = Events::follow(path).finish(&mut |event| events.push(event));
    (events, end)
}
