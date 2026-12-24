//! The numbers of an answer in the words of the view: a sum with what it lacks, one run's middle
//! and spread, a share.

use crate::fmt::{self, UNKNOWN};
use fastgate_analyze::{Part, RunRow, Side, Time};
use std::time::Duration;

pub(super) fn ms(time: Duration) -> u64 {
    time.number()
}

/// A time that was added up, with how many of its parts nobody measured. A sum that lacks more
/// than half of them is no number.
pub(super) fn time(sum: &Time) -> String {
    let (known, unknown) = (sum.recorded(), sum.unknown());
    match sum.mostly().map(|sum| fmt::took(ms(sum))) {
        Some(said) if unknown == 0 => said,
        Some(said) => format!("{said} ({} unknown)", fmt::number(unknown)),
        None if known == 0 => UNKNOWN.to_owned(),
        None => {
            let (known, all) = (fmt::number(known), fmt::number(known + unknown));
            format!("{UNKNOWN} ({known} of {all} known)")
        }
    }
}

/// The same where there is no room for what it lacks, which the detail says.
pub(super) fn short(sum: &Time) -> String {
    let said = sum.mostly().map(|sum| fmt::took(ms(sum)));
    said.unwrap_or_else(|| UNKNOWN.to_owned())
}

/// What is known of it, where another line says how much is not.
pub(super) fn known(sum: &Time) -> String {
    let said = sum.total().map(|sum| fmt::took(ms(sum)));
    said.unwrap_or_else(|| UNKNOWN.to_owned())
}

pub(super) fn share(share: Option<f64>) -> String {
    const WHOLE: u64 = 1_000_000;
    let part = share.map(|share| whole(share * WHOLE as f64));
    let said = part.and_then(|part| fmt::percent(part, WHOLE));
    said.unwrap_or_else(|| UNKNOWN.to_owned())
}

/// A time in milliseconds or a number of bytes has far fewer digits than either type can hold.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn whole(value: f64) -> u64 {
    value.round().max(0.0) as u64
}

/// What a number of one run counts, and so how it is written.
#[derive(Clone, Copy)]
pub(super) enum Unit {
    Time,
    Threads,
    Memory,
    Share,
}

impl Unit {
    fn say(self, value: f64) -> String {
        match self {
            Self::Time => fmt::took(whole(value)),
            Self::Threads => fmt::threads(value),
            Self::Memory => fmt::gib(whole(value)),
            Self::Share => share(Some(value)),
        }
    }

    pub(super) fn middle(self, side: &Side) -> String {
        let middle = side.middle.map(|middle| self.say(middle));
        middle.unwrap_or_else(|| UNKNOWN.to_owned())
    }

    /// The middle run, then the usual spread where it reads otherwise: `58s, usually 51s to 1m 10s`.
    pub(super) fn spread(self, side: &Side) -> String {
        let middle = self.middle(side);
        let ends = side.low.zip(side.high).filter(|_| side.runs > 1);
        let ends = ends.map(|(low, high)| (self.say(low), self.say(high)));
        match ends.filter(|(low, high)| *low != middle || *high != middle) {
            Some((low, high)) => format!("{middle}, usually {low} to {high}"),
            None => middle,
        }
    }
}

pub(super) fn count(n: usize) -> String {
    fmt::number(n as u64)
}

pub(super) fn times(n: usize) -> String {
    fmt::count(n as u64, "time", "times")
}

pub(super) fn runs(n: usize) -> String {
    fmt::count(n as u64, "run", "runs")
}

pub(super) fn targets(n: u64) -> String {
    fmt::count(n, "target", "targets")
}

/// The command as it was typed, or the part of it that is kept.
pub(super) fn command(run: &RunRow) -> String {
    match &run.args {
        Some(args) if args.is_empty() => run.command.clone(),
        Some(args) => format!("{} {}", run.command, args.join(" ")),
        None => format!("{} (its arguments are not kept)", run.command),
    }
}

/// The ID to ask about the run with.
pub(super) fn id(run: &RunRow) -> &str {
    run.short_id.as_deref().unwrap_or(&run.run_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sum_says_what_it_lacks_and_is_never_zero_for_unknown() {
        let sum = |parts: &[Option<u64>]| {
            Time::of(parts.iter().map(|part| part.map(Duration::from_secs)))
        };
        let said = [
            (sum(&[Some(60), Some(1)]), "1m 01s", "1m 01s"),
            (sum(&[Some(60), None]), "1m 00s (1 unknown)", "1m 00s"),
            (
                sum(&[Some(60), None, None]),
                "unknown (1 of 3 known)",
                UNKNOWN,
            ),
            (sum(&[None]), UNKNOWN, UNKNOWN),
            (sum(&[]), "0ms", "0ms"),
        ];
        for (sum, long, brief) in said {
            assert_eq!((time(&sum).as_str(), short(&sum).as_str()), (long, brief));
        }
        assert_eq!([share(None), share(Some(0.254))], [UNKNOWN, "25%"]);
    }

    #[test]
    fn a_spread_stands_there_only_where_it_reads_otherwise_than_the_middle() {
        let of = |low, high| Side {
            runs: 5,
            unknown: 0,
            middle: Some(57_000.0),
            low: Some(low),
            high: Some(high),
        };
        assert_eq!(Unit::Time.spread(&of(57_000.0, 57_100.0)), "57s");
        let wide = Unit::Time.spread(&of(51_000.0, 57_000.0));
        assert_eq!(wide, "57s, usually 51s to 57s");
    }
}
