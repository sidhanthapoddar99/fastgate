//! The log of the opened target: asked for, read or missing, its lines, and where a failure
//! stands in it.

use crate::LogText;
use crate::clean;
use fastgate_status::CommandFailure;

/// At most this much of a log is read. Of a longer one, its end.
pub(crate) const MOST: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub(crate) enum LogState {
    Reading { ticket: u64 },
    Read(Log),
    Missing(String),
}

pub(crate) enum LogMove {
    Asked {
        ticket: u64,
    },
    Came {
        ticket: u64,
        read: Result<Log, String>,
    },
    /// The target has no log to ask for.
    NoneKept(String),
}

impl LogState {
    /// An answer to an older question changes nothing: the person went on to another target
    /// before it came.
    pub(crate) fn advance(&mut self, step: LogMove) {
        *self = match (&*self, step) {
            (_, LogMove::Asked { ticket }) => Self::Reading { ticket },
            (_, LogMove::NoneKept(why)) => Self::Missing(why),
            (Self::Reading { ticket: asked }, LogMove::Came { ticket, read })
                if *asked == ticket =>
            {
                read.map_or_else(Self::Missing, Self::Read)
            }
            (_, LogMove::Came { .. }) => return,
        };
    }

    pub(crate) fn read(&self) -> Option<&Log> {
        match self {
            Self::Read(log) => Some(log),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Log {
    text: String,
    /// Where each line begins.
    starts: Vec<usize>,
    /// The whole size, when only the end was read.
    whole: Option<u64>,
}

impl Log {
    /// Cleans the text of escape codes once, so a log cannot write to the terminal.
    pub(crate) fn new(read: LogText) -> Self {
        let whole = (read.whole > MOST as u64).then_some(read.whole);
        let mut raw = read.text.as_str();
        // The end of a file begins inside a line, and half a line can mislead.
        if whole.is_some() {
            raw = raw.split_once('\n').map_or(raw, |(_, rest)| rest);
        }
        let mut text = String::with_capacity(raw.len());
        let mut starts = Vec::new();
        for line in raw.lines() {
            starts.push(text.len());
            clean::line(line, &mut text);
            text.push('\n');
        }
        Self {
            text,
            starts,
            whole,
        }
    }

    pub(crate) fn lines(&self) -> usize {
        self.starts.len()
    }

    /// Empty for a line that is not there.
    pub(crate) fn line(&self, at: usize) -> &str {
        let Some(from) = self.starts.get(at) else {
            return "";
        };
        let to = self.starts.get(at + 1).copied();
        let to = to.unwrap_or(self.text.len());
        self.text[*from..to].trim_end_matches('\n')
    }

    /// `None` when the whole log was read, so its line numbers are right.
    pub(crate) fn end_of(&self) -> Option<u64> {
        self.whole
    }

    /// The lines that hold this text, as one phrase and in either case.
    pub(crate) fn find(&self, text: &str) -> Vec<usize> {
        let text = text.to_lowercase();
        if text.is_empty() {
            return Vec::new();
        }
        (0..self.lines())
            .filter(|at| self.line(*at).to_lowercase().contains(&text))
            .collect()
    }

    /// The first line that holds the place, else the cause's first line, else the test's name.
    pub(crate) fn failure_at(&self, failure: &CommandFailure) -> Option<usize> {
        let cause = failure.cause.iter().map(|l| l.trim());
        let cause = cause.into_iter().find(|l| !l.is_empty());
        [
            failure.location.as_deref(),
            cause,
            failure.case_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .find_map(|text| (0..self.lines()).find(|at| self.line(*at).contains(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(text: &str) -> Log {
        Log::new(LogText {
            text: text.into(),
            whole: text.len() as u64,
        })
    }

    fn failure(location: Option<&str>, cause: &str, case: Option<&str>) -> CommandFailure {
        CommandFailure {
            target: "api".into(),
            case_id: case.map(Into::into),
            status: "failed".into(),
            why: None,
            location: location.map(Into::into),
            cause: vec![String::new(), format!("  {cause}")],
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: None,
            log: None,
        }
    }

    #[test]
    fn every_pair_of_state_and_answer_goes_where_the_table_says() {
        let named = |s: &LogState| match s {
            LogState::Reading { ticket } => format!("reading {ticket}"),
            LogState::Read(_) => "read".into(),
            LogState::Missing(_) => "missing".into(),
        };
        let states = || {
            [
                LogState::Reading { ticket: 1 },
                LogState::Read(log("a")),
                LogState::Missing("gone".into()),
            ]
        };
        let came = |ticket, read| LogMove::Came { ticket, read };
        for mut s in states() {
            s.advance(LogMove::Asked { ticket: 2 });
            assert_eq!(named(&s), "reading 2");
        }
        for mut s in states() {
            s.advance(LogMove::NoneKept("none".into()));
            assert_eq!(named(&s), "missing");
        }
        let [mut reading, mut read, mut missing] = states();
        reading.advance(came(7, Ok(log("old"))));
        assert_eq!(
            named(&reading),
            "reading 1",
            "an answer to another question"
        );
        reading.advance(came(1, Err("gone".into())));
        assert_eq!(named(&reading), "missing");
        let mut reading = LogState::Reading { ticket: 1 };
        reading.advance(came(1, Ok(log("a"))));
        assert_eq!(named(&reading), "read");
        for (s, name) in [(&mut read, "read"), (&mut missing, "missing")] {
            s.advance(came(1, Ok(log("b"))));
            assert_eq!(named(s), name);
        }
    }

    #[test]
    fn a_log_cannot_write_to_the_terminal() {
        let l = log(
            "\x1b[31mred\x1b[0m\ttab\n10%\r50%\rdone\n\x1b]52;c;aGk=\x07copied\x1b]0;t\x1b\\!\r\n\
             \x1b(Bplain\x08\u{202e}turned",
        );
        let lines: Vec<_> = (0..l.lines()).map(|i| l.line(i)).collect();
        assert_eq!(lines, ["red    tab", "done", "copied!", "plainturned"]);
        assert_eq!(l.line(99), "");
    }

    #[test]
    fn a_failure_is_found_by_its_place_then_its_cause_then_its_test() {
        let l = log("test a::one ... FAILED\npanicked at src/a.rs:9:5:\nleft 1, right 2\n");
        let at = |f: CommandFailure| l.failure_at(&f);
        let one = Some("a::one");
        assert_eq!(at(failure(Some("src/a.rs:9"), "left 1", one)), Some(1));
        assert_eq!(at(failure(Some("src/b.rs:1"), "left 1", one)), Some(2));
        assert_eq!(at(failure(None, "hidden", one)), Some(0));
        assert_eq!(at(failure(None, "hidden", None)), None);
    }

    #[test]
    fn a_search_is_one_phrase_in_either_case() {
        let l = log("Left 1\nright left 1\nleft  1\n");
        assert_eq!(l.find("left 1"), [0, 1]);
        assert!(l.find("").is_empty());
    }

    #[test]
    fn the_end_of_a_long_log_says_so_and_drops_its_half_line() {
        let whole = MOST as u64 + 1;
        let l = Log::new(LogText {
            text: "alf a line\nnext\n".into(),
            whole,
        });
        assert_eq!((l.lines(), l.line(0)), (1, "next"));
        assert_eq!(l.end_of(), Some(whole));
        assert_eq!(log("a\nb").end_of(), None);
    }
}
