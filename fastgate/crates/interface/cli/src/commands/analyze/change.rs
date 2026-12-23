//! The views that say what changed: `fastgate analyze compare` holds runs against others, and
//! `fastgate analyze trend` follows one target over time. Both judge a difference by one rule,
//! which `fastgate-analyze` keeps.

pub(super) mod compare;
mod table;
pub(super) mod trend;
mod two;

use super::page::maybe;
use fastgate_analyze::{FEW, Side, Verdict};
use fastgate_base::format::duration;

/// The rule, as both views and their help say it.
fn rule() -> String {
    format!(
        "A difference is clear when each side has at least {FEW} runs and the middle run of each \
         side lies outside the usual spread of the other, which goes from its lowest run to its \
         highest without the lowest and the highest tenth. Everything else is no clear difference."
    )
}

/// The same for two single runs.
fn rule_of_two() -> String {
    format!(
        "Two single runs differ clearly when they are further apart than the usual spread of the \
         last 20 kept runs like them is wide, and at least {FEW} such runs are kept."
    )
}

/// What a number counts, and so how it is written.
#[derive(Clone, Copy)]
enum Unit {
    Time,
    Threads,
}

impl Unit {
    fn say(self, value: f64) -> String {
        match self {
            // A time in milliseconds has far fewer digits than these numbers can hold.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Self::Time => duration(value.round().max(0.0) as u64),
            Self::Threads => format!("{value:.1}"),
        }
    }

    fn middle(self, side: &Side) -> String {
        maybe(side.middle, |middle| self.say(middle))
    }

    /// `58s to 1m10s`, or nothing for one run or none.
    fn spread(self, side: &Side) -> String {
        match side.low.zip(side.high) {
            Some((low, high)) if side.runs > 1 => {
                format!("{} to {}", self.say(low), self.say(high))
            }
            _ => String::new(),
        }
    }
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

/// `24% less`, `31% more`, `3.2 times as much`, or that there is no clear difference.
fn said(verdict: Verdict, by: Option<f64>) -> String {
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
