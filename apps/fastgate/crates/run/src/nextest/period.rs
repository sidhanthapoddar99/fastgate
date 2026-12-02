//! nextest's durations, which it reads with the `humantime` syntax: one or more `<number><unit>`
//! parts, spaces allowed between them, such as `60s`, `1hr` or `2min 30s`. Anything else is an
//! error, so a cap that cannot be read is never taken as one that holds.

use std::time::Duration;

/// The duration `text` names, or why it names none.
pub fn parse(text: &str) -> Result<Duration, String> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return Err("an empty duration".into());
    }
    let mut total = Duration::ZERO;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(format!(
                "`{text}` is not a duration: a number must come first"
            ));
        }
        let n: u64 = rest[..digits]
            .parse()
            .map_err(|e| format!("`{text}`: {e}"))?;
        rest = &rest[digits..];
        let unit_len = rest
            .find(|c: char| c.is_ascii_digit() || c.is_whitespace())
            .unwrap_or(rest.len());
        let unit = &rest[..unit_len];
        let each = unit_of(unit).ok_or_else(|| format!("`{text}`: `{unit}` is not a unit"))?;
        let part = each
            .checked_mul(u32::try_from(n).map_err(|_| format!("`{text}` is too long"))?)
            .ok_or_else(|| format!("`{text}` is too long"))?;
        total = total
            .checked_add(part)
            .ok_or_else(|| format!("`{text}` is too long"))?;
        rest = rest[unit_len..].trim_start();
    }
    Ok(total)
}

/// One unit as `humantime` spells it.
fn unit_of(unit: &str) -> Option<Duration> {
    const MIN: u64 = 60;
    const HOUR: u64 = 3600;
    const DAY: u64 = 86_400;
    Some(match unit {
        "nsec" | "ns" => Duration::from_nanos(1),
        "usec" | "us" | "µs" => Duration::from_micros(1),
        "msec" | "ms" => Duration::from_millis(1),
        "seconds" | "second" | "sec" | "s" => Duration::from_secs(1),
        "minutes" | "minute" | "min" | "mins" | "m" => Duration::from_secs(MIN),
        "hours" | "hour" | "hr" | "hrs" | "h" => Duration::from_secs(HOUR),
        "days" | "day" | "d" => Duration::from_secs(DAY),
        "weeks" | "week" | "w" => Duration::from_secs(7 * DAY),
        // humantime's month and year are 30.44 and 365.25 days.
        "months" | "month" | "M" => Duration::from_secs(2_630_016),
        "years" | "year" | "y" => Duration::from_secs(31_557_600),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_nextest_takes_is_read() {
        let s = |n| Duration::from_secs(n);
        assert_eq!(parse("60s"), Ok(s(60)));
        assert_eq!(parse("1hr"), Ok(s(3600)));
        assert_eq!(parse("2min 30s"), Ok(s(150)));
        assert_eq!(parse("1h30m"), Ok(s(5400)));
        assert_eq!(parse("500ms"), Ok(Duration::from_millis(500)));
    }

    #[test]
    fn a_duration_that_cannot_be_read_is_an_error() {
        for bad in ["", "s", "10", "10 parsecs", "1.5s", "-1s"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
