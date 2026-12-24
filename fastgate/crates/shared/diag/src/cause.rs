//! A failure's kept words, read for a person: what kind of failure it is, its gist in one short
//! line, the two values a failed comparison held and where they first differ, and its message
//! laid out to read: escapes undone, JSON documents pretty-printed, long printed values broken at
//! their brackets. Every view that names a failure reads it here, so they all say it the same way.
//!
//! The rules are general: a long value is anything in brackets or quotes, whatever printed it; the
//! two sides of a comparison are two lines that name them; the kind comes from fastgate's own
//! verdict first and then from the words a test tool starts its message with.

mod lay;
mod scan;
#[cfg(test)]
mod tests;

use crate::blocked::Blocked;
pub use lay::lay;
use scan::{CUT, fold};

/// A value or a quoted text longer than this many characters stands as `{…}` in a gist.
pub const FOLD: usize = 24;

/// What kind of failure it was, in the word a person uses for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Assertion,
    Panic,
    /// A process ended with this exit code.
    Exit(i64),
    TimedOut,
    OverBudget,
    Flaky,
    NoResult,
    NotRun,
    Failed,
}

impl Kind {
    pub fn word(self) -> String {
        match self {
            Self::Assertion => "assertion".into(),
            Self::Panic => "panic".into(),
            Self::Exit(code) => format!("exit {code}"),
            Self::TimedOut => "timed out".into(),
            Self::OverBudget => "over budget".into(),
            Self::Flaky => "flaky".into(),
            Self::NoResult => "no result".into(),
            Self::NotRun => "not run".into(),
            Self::Failed => "failed".into(),
        }
    }
}

/// fastgate's own verdicts, which say more than any words of the test.
const JUDGED: [(&str, Kind); 5] = [
    ("timed_out", Kind::TimedOut),
    ("over_budget", Kind::OverBudget),
    ("flaky", Kind::Flaky),
    ("no_result", Kind::NoResult),
    ("no_time", Kind::OverBudget),
];

/// The words test tools start a message with, and the kind each one means.
const LEADS: [(&str, Kind); 8] = [
    ("assertion", Kind::Assertion),
    ("AssertionError", Kind::Assertion),
    ("assert ", Kind::Assertion),
    ("expect(", Kind::Assertion),
    ("Error: expect(", Kind::Assertion),
    ("called `", Kind::Panic),
    ("panicked", Kind::Panic),
    ("thread '", Kind::Panic),
];

/// The words before an exit code.
const EXITS: [&str; 4] = [
    "exit status: ",
    "exit code: ",
    "exit code ",
    "exited with code ",
];

/// The names of the two sides of a comparison, as test tools print them, one per line.
const SIDES: [(&str, &str); 3] = [
    ("left", "right"),
    ("expected", "received"),
    ("expected", "actual"),
];

/// What comes before the path of the log in a cause that names it.
const LOG: &str = "; see ";

/// The two values of a failed comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides {
    pub names: [String; 2],
    /// The values as kept; a value cut where its line was kept ends in `…`.
    pub values: [String; 2],
    /// The character where they first differ. `None` when what was kept of them agrees.
    pub differs: Option<usize>,
    /// A value was cut, so two that agree as far as they were kept may still differ.
    pub cut: bool,
}

/// A failure read for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub kind: Kind,
    /// One short line with every long value folded. `None` when no words were kept.
    pub gist: Option<String>,
    pub sides: Option<Sides>,
    /// The message without the lines of the sides, laid out to read.
    pub message: Vec<String>,
    /// The gist folded a long value of the message's first line, so a reader who needs every
    /// value reads that line too.
    pub folded: bool,
}

impl Read {
    /// Whether the gist says all that the message does, so a view need not show both. The sides
    /// are not part of the message: a view shows them on their own.
    pub fn whole(&self) -> bool {
        match self.message.as_slice() {
            [] => true,
            [one] => self.gist.as_deref() == Some(one.as_str()) || unframed(one) == Some(""),
            _ => false,
        }
    }
}

/// Reads the kept lines of a failure. `status` and `why` are fastgate's own words for it, such as
/// `not_run` and `timed_out`.
pub fn read(lines: &[String], status: Option<&str>, why: Option<&str>) -> Read {
    let said: Vec<&str> = lines
        .iter()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect();
    let sides = sides(&said);
    let words: Vec<&str> = said
        .iter()
        .copied()
        .filter(|l| sides.as_ref().is_none_or(|(_, at)| !at.contains(l)))
        .collect();
    let sides = sides.map(|(sides, _)| sides);
    let first = words.first().map(|l| without_log(l.trim()));
    let message: Vec<String> = words.iter().flat_map(|l| lay(l.trim())).collect();
    let said = first.map(|first| unframed(first).unwrap_or(first));
    let folded = said.is_some_and(|said| fold(said, FOLD) != said);
    Read {
        folded,
        kind: kind(first, sides.is_some(), status, why),
        gist: gist(first, sides.as_ref()),
        sides,
        message,
    }
}

/// The kind, from fastgate's verdict first and then from the words of the test.
fn kind(first: Option<&str>, compared: bool, status: Option<&str>, why: Option<&str>) -> Kind {
    if status == Some("not_run") {
        return Kind::NotRun;
    }
    let judged = JUDGED.iter().find(|(word, _)| Some(*word) == why);
    if let Some((_, kind)) = judged {
        return *kind;
    }
    let first = first.unwrap_or_default();
    let lead = LEADS.iter().find(|(lead, _)| first.starts_with(lead));
    match (lead, exit(first)) {
        (Some((_, kind)), _) => *kind,
        (None, Some(code)) => Kind::Exit(code),
        (None, None) if compared => Kind::Assertion,
        _ => Kind::Failed,
    }
}

/// The exit code a message names.
fn exit(text: &str) -> Option<i64> {
    EXITS.iter().find_map(|words| {
        let (_, rest) = text.split_once(words)?;
        let digits = rest.trim_start_matches('-');
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        let sign = rest.len() - digits.len();
        rest[..sign + end].parse().ok()
    })
}

/// The gist: the words after an assertion's frame, else the two sides, with long values folded.
fn gist(first: Option<&str>, sides: Option<&Sides>) -> Option<String> {
    let compared = sides.map(|s| {
        let [a, b] = &s.names;
        let [x, y] = s.values.each_ref().map(|v| fold(v, FOLD));
        format!("{a} {x}, {b} {y}")
    });
    let Some(first) = first else {
        return compared;
    };
    if let Some(blocked) = Blocked::read(first) {
        let (step, why) = (blocked.by.step, blocked.by.why);
        let why = why.map_or_else(String::new, |why| format!(": {}", fold(why, FOLD)));
        return Some(format!("`{step}` failed{why}"));
    }
    let said = unframed(first).unwrap_or(first);
    match (said.is_empty(), compared) {
        (true, Some(compared)) => Some(compared),
        (true, None) => Some(fold(first, FOLD)),
        (false, _) => Some(fold(said, FOLD)),
    }
}

/// What an assertion says after its frame: `assertion `left == right` failed: <this>`. `None`
/// when the line has no such frame.
fn unframed(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("assertion")?;
    let (_, said) = rest.split_once("failed")?;
    Some(said.trim_start_matches(':').trim())
}

/// A cause without the path of its log, because each view says where the log is. The path can
/// hold spaces, so it goes on to the end.
fn without_log(text: &str) -> &str {
    let path = |rest: &str| rest.starts_with(['/', '~', '\\']) || rest.get(1..3) == Some(":\\");
    match text.rsplit_once(LOG) {
        Some((said, rest)) if path(rest) => said,
        _ => text,
    }
}

/// The two sides of a comparison, and the lines they were read from.
fn sides<'a>(said: &[&'a str]) -> Option<(Sides, [&'a str; 2])> {
    let value = |name: &str, line: &'a str| -> Option<&'a str> {
        let (label, value) = line.trim().split_once(':')?;
        label
            .trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim())
    };
    SIDES.iter().find_map(|(a, b)| {
        let (at, x) = said
            .iter()
            .enumerate()
            .find_map(|(at, l)| Some((at, value(a, l)?)))?;
        let mut after = said.iter().skip(at + 1);
        let (line, y) = after.find_map(|l| Some((*l, value(b, l)?)))?;
        let (differs, cut) = differs(x, y);
        let sides = Sides {
            names: [(*a).to_owned(), (*b).to_owned()],
            values: [x.to_owned(), y.to_owned()],
            differs,
            cut,
        };
        Some((sides, [said[at], line]))
    })
}

/// Where two values first differ, and whether either was cut. Past the end of the shorter one
/// they differ only when it was kept whole, because a cut one may go on as the other does.
fn differs(x: &str, y: &str) -> (Option<usize>, bool) {
    let ((x, x_cut), (y, y_cut)) = (kept(x), kept(y));
    let at = x.chars().zip(y.chars()).position(|(p, q)| p != q);
    let (n, m) = (x.chars().count(), y.chars().count());
    let shorter_whole = (n < m && !x_cut) || (m < n && !y_cut);
    let at = at.or_else(|| shorter_whole.then(|| n.min(m)));
    (at, x_cut || y_cut)
}

/// A value without the cut's mark, and whether it had one.
fn kept(value: &str) -> (&str, bool) {
    (
        value.strip_suffix(CUT).unwrap_or(value),
        value.ends_with(CUT),
    )
}
