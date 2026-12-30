//! `--since` and `--until`: so long ago, a day, or a release of fastgate.

use super::page;
use super::source::Source;
use crate::frame::spec::Failure;
use fastgate_analytics::{commands, local_time};
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use serde::Serialize;

pub(super) const FORMS: &str = "so long ago (30m, 24h, 7d), a day (2026-12-19), or a release (0.7.0, whose first run here counts)";
pub(super) const CALENDAR: &str = "a length (30m, 24h, 7d, 2w) or a local day (2026-12-19)";

/// From the first of these moments on, and before the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) struct Period {
    pub(super) since_ms: i64,
    pub(super) until_ms: i64,
}

impl Period {
    /// A period in a checkout, where no run dates a release.
    pub(super) fn calendar(now_ms: i64, since: &str, until: Option<&str>) -> Result<Self, Failure> {
        let at = |word: &str| {
            date_or_length(now_ms, word)?.ok_or_else(|| {
                let why = format!("give {CALENDAR} in place of `{word}`");
                Failure::from(Diagnostic::error(&USAGE, why))
            })
        };
        let since_ms = at(since)?.0;
        let until_ms = until.map(at).transpose()?.map_or(now_ms, |day| day.1);
        Self::checked(since_ms, until_ms, until)
    }

    pub(super) fn of(source: &Source, since: &str, until: Option<&str>) -> Result<Self, Failure> {
        let (since_ms, _) = moment(source, since)?;
        Self::from(source, since_ms, until)
    }

    /// From a moment that is known already.
    pub(super) fn from(
        source: &Source,
        since_ms: i64,
        until: Option<&str>,
    ) -> Result<Self, Failure> {
        let until_ms = match until {
            Some(until) => moment(source, until)?.1,
            // The last run can have started in this very millisecond.
            None => source.now_ms.saturating_add(1),
        };
        Self::checked(since_ms, until_ms, until)
    }

    fn checked(since_ms: i64, until_ms: i64, until: Option<&str>) -> Result<Self, Failure> {
        if since_ms >= until_ms {
            let since = page::moment(since_ms);
            let until = until.unwrap_or("now");
            let why = format!("the period from {since} to {until} holds no time");
            return Err(Diagnostic::error(&USAGE, why).into());
        }
        Ok(Self { since_ms, until_ms })
    }

    /// The period that ends where this one starts: as long as `asked` says, or from the day or the
    /// release it names. Without it, as long as this one.
    pub(super) fn before(self, source: &Source, asked: Option<&str>) -> Result<Self, Failure> {
        let until_ms = self.since_ms;
        let since_ms = match asked.map(|asked| (asked, length(asked))) {
            None => until_ms.saturating_sub(self.until_ms.saturating_sub(until_ms)),
            Some((_, Some(ms))) => until_ms.saturating_sub(ms),
            Some((asked, None)) => moment(source, asked)?.0,
        };
        if since_ms >= until_ms {
            let asked = asked.unwrap_or_default();
            let why = format!("--before {asked} holds no time before --since");
            return Err(Diagnostic::error(&USAGE, why).into());
        }
        Ok(Self { since_ms, until_ms })
    }
}

/// The moment `asked` names, once as the start of a period and once as its end. The two differ for
/// a day, which belongs to the period whole.
fn date_or_length(now_ms: i64, asked: &str) -> Result<Option<(i64, i64)>, Failure> {
    if let Some(ms) = length(asked) {
        let at = now_ms.saturating_sub(ms);
        return Ok(Some((at, at)));
    }
    Ok(local_time::day(asked)?)
}

fn moment(source: &Source, asked: &str) -> Result<(i64, i64), Failure> {
    if let Some(day) = date_or_length(source.now_ms, asked)? {
        return Ok(day);
    }
    let release = asked.strip_prefix('v').unwrap_or(asked);
    if let Some(at) = source.ask(|reader| commands::first_of_version(reader, release))? {
        return Ok((at, at));
    }
    let why = format!("`{asked}` is no time: give {FORMS}");
    let fault = Diagnostic::error(&USAGE, why);
    Err(match is_release(release) {
        true => fault.note(format!("no kept run was made by fastgate {release}")),
        false => fault,
    }
    .into())
}

/// `7d` as milliseconds.
pub(in crate::commands) fn length(text: &str) -> Option<i64> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let minutes = match unit {
        "m" => 1,
        "h" => 60,
        "d" => 24 * 60,
        "w" => 7 * 24 * 60,
        _ => return None,
    };
    let number: u32 = number.parse().ok()?;
    i64::from(number).checked_mul(minutes * 60 * 1000)
}

fn is_release(text: &str) -> bool {
    text.contains('.') && text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_is_a_number_and_a_unit() {
        let minute = 60 * 1000;
        let read = [
            ("30m", Some(30 * minute)),
            ("24h", Some(24 * 60 * minute)),
            ("7d", Some(7 * 24 * 60 * minute)),
            ("2w", Some(14 * 24 * 60 * minute)),
            ("0.7.0", None),
            ("-1d", None),
            ("7", None),
            ("d", None),
            ("", None),
            ("7µ", None),
        ];
        for (text, ms) in read {
            assert_eq!(length(text), ms, "{text}");
        }
    }
}
