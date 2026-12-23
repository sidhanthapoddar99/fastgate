//! The views that say what changed: `fastgate analyze compare` holds runs against others, and
//! `fastgate analyze trend` follows one target over time. Both judge a difference by one rule,
//! which `fastgate-analyze` keeps.

pub(super) mod compare;
mod table;
pub(super) mod trend;
mod two;

use super::page::{maybe, percent};
use fastgate_analyze::{FEW, Side, Verdict};
use fastgate_base::format::{bytes, duration};

/// The rule, as both views and their help say it.
fn rule() -> String {
    format!(
        "A difference is clear when each side has at least {FEW} runs and the middle run of each \
         side lies outside the usual spread of the other, which goes from its lowest run to its \
         highest without the lowest and the highest tenth. Everything else is no clear difference."
    )
}

/// What the numbers of one run beside their usual spread say, for a view that judges no
/// difference.
pub(super) const ONE_RUN: &str = "\
    Each number is that of the middle run. The usual spread goes from the lowest run to the \
    highest without the lowest and the highest tenth.";

/// The same for two single runs.
fn rule_of_two() -> String {
    format!(
        "Two single runs differ clearly when they are further apart than the usual spread of the \
         last 20 kept runs like them is wide, and at least {FEW} such runs are kept."
    )
}

/// What a number counts, and so how it is written.
#[derive(Clone, Copy)]
pub(super) enum Unit {
    Time,
    Threads,
    Bytes,
    Share,
}

impl Unit {
    pub(super) fn say(self, value: f64) -> String {
        match self {
            Self::Time => duration(whole(value)),
            Self::Threads => format!("{value:.1}"),
            Self::Bytes => bytes(whole(value)),
            Self::Share => percent(value),
        }
    }

    pub(super) fn middle(self, side: &Side) -> String {
        maybe(side.middle, |middle| self.say(middle))
    }

    /// `58s to 1m10s`, or nothing for one run or none.
    pub(super) fn spread(self, side: &Side) -> String {
        match side.low.zip(side.high) {
            Some((low, high)) if side.runs > 1 => {
                format!("{} to {}", self.say(low), self.say(high))
            }
            _ => String::new(),
        }
    }
}

/// A time in milliseconds and a number of bytes have far fewer digits than either can hold.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(value: f64) -> u64 {
    value.round().max(0.0) as u64
}

/// The longest name in a table whose other columns are wide.
const NAME: usize = 44;

fn short(name: &str) -> String {
    match name.char_indices().nth(NAME) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_owned(),
    }
}

/// How many runs know the number, and how many do not.
fn runs(side: &Side) -> String {
    match side.unknown {
        0 => side.runs.to_string(),
        unknown => format!("{} ({unknown} unknown)", side.runs),
    }
}

/// What a target's time holds, and what `can be a wait` beside a difference says.
const WAITS: &str = "\
    A target's time is without what it waited for others and ran nothing itself, such as a build of \
    the run that serves it too, a test slot or memory. fastgate records that since 0.7.1, so the \
    time of an older run can hold such waits. A difference that `can be a wait` is no proof that \
    the target changed: some runs of the slower side do not say what they waited, or their waits \
    for the test database, which other runs held, are long enough to make it.";

/// `24% less`, `31% more`, `3.2 times as much`, or that there is no clear difference, and whether a
/// clear one can be a wait for others.
fn said(verdict: Verdict, by: Option<f64>, can_be_waiting: bool) -> String {
    let wait = if can_be_waiting {
        ", can be a wait"
    } else {
        ""
    };
    format!("{}{wait}", differs(verdict, by))
}

fn differs(verdict: Verdict, by: Option<f64>) -> String {
    match verdict {
        Verdict::NoClearDifference => "no clear difference".to_owned(),
        Verdict::TooFewRuns => "no clear difference (too few runs)".to_owned(),
        Verdict::Less | Verdict::More => match by {
            None => "more".to_owned(),
            Some(by) if by >= 1.0 => format!("{:.1} times as much", by + 1.0),
            Some(by) if by.abs() < 0.01 => format!("{:.1}% {}", by.abs() * 100.0, word(by)),
            Some(by) => format!("{:.0}% {}", by.abs() * 100.0, word(by)),
        },
    }
}

fn word(by: f64) -> &'static str {
    if by < 0.0 { "less" } else { "more" }
}
