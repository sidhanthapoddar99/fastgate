//! Durations written as text: whole numbers with units, such as `30s`, `500ms` or `1m30s`.

use crate::tree::source::Source;
use fast_gate_diag::{Diagnostic, codes};
use std::time::Duration;

/// The fault for a text at a key that is not a duration, or `None` when it is one.
pub fn fault(text: &str, source: &Source, key: &str) -> Option<Diagnostic> {
    let why = parse(text).err()?;
    let diag = Diagnostic::error(
        &codes::config::BAD_DURATION,
        format!("`{key}`: `{text}` is not a duration: {why}"),
    );
    Some(match source.location(key) {
        Some(loc) => diag.at(loc),
        None => diag,
    })
}

/// The form of a duration, for the schema and the loader alike: parts from largest to
/// smallest unit, each unit at most once, each number whole, above zero and with no leading
/// zero. Empty text is refused by the schema's `minLength` and by [`parse`].
pub const PATTERN: &str = r"^([1-9][0-9]*h)?([1-9][0-9]*m)?([1-9][0-9]*s)?([1-9][0-9]*ms)?$";

const UNITS: [&str; 4] = ["h", "m", "s", "ms"];

/// Parses a duration in the form [`PATTERN`] gives. The error says what is wrong with the text.
pub fn parse(text: &str) -> Result<Duration, String> {
    if text.is_empty() {
        return Err("it is empty".into());
    }
    let mut total = Duration::ZERO;
    let mut last: Option<usize> = None;
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (number, after) = rest.split_at(digits);
        let unit_len = after
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(after.len());
        let (unit, next) = after.split_at(unit_len);
        let rank = rank(number, unit, rest)?;
        if last.is_some_and(|l| l >= rank) {
            return Err(format!(
                "`{unit}` comes after a smaller or equal unit; write each unit once, largest first, such as `1m30s`"
            ));
        }
        last = Some(rank);
        total = total
            .checked_add(part(number, unit)?)
            .ok_or_else(|| "it is too large".to_owned())?;
        rest = next;
    }
    Ok(total)
}

/// The place of `unit` in [`UNITS`], once `number` is known to be a valid number.
fn rank(number: &str, unit: &str, rest: &str) -> Result<usize, String> {
    if number.is_empty() {
        return Err(format!("expected a number at `{rest}`"));
    }
    if number.starts_with('0') {
        return Err(format!(
            "`{number}` is zero or starts with 0; write a whole number above zero, such as 5"
        ));
    }
    UNITS
        .iter()
        .position(|u| *u == unit)
        .ok_or_else(|| match unit {
            "" => format!("`{number}` has no unit; add `ms`, `s`, `m` or `h`"),
            other => format!("`{other}` is not a unit; use `ms`, `s`, `m` or `h`"),
        })
}

/// One number and its unit.
fn part(number: &str, unit: &str) -> Result<Duration, String> {
    let too_large = || format!("`{number}{unit}` is too large");
    let n: u64 = number.parse().map_err(|_| too_large())?;
    let secs = |per: u64| {
        n.checked_mul(per)
            .map(Duration::from_secs)
            .ok_or_else(too_large)
    };
    match unit {
        "ms" => Ok(Duration::from_millis(n)),
        "s" => Ok(Duration::from_secs(n)),
        "m" => secs(60),
        _ => secs(3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_add_up() {
        assert_eq!(parse("30s"), Ok(Duration::from_secs(30)));
        assert_eq!(parse("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse("1m30s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse("2h"), Ok(Duration::from_secs(7200)));
    }

    #[test]
    fn bad_text_says_why() {
        for (text, why) in [
            ("", "empty"),
            ("30", "no unit"),
            ("30 s", "not a unit"),
            ("1.5s", "not a unit"),
            ("s", "expected a number"),
            ("0s", "above zero"),
            ("01s", "starts with 0"),
            ("1s1s", "largest first"),
            ("30s1m", "largest first"),
            ("99999999999999999999s", "too large"),
            ("9999999999999999h", "too large"),
        ] {
            let err = parse(text).expect_err(text);
            assert!(err.contains(why), "{text}: {err}");
        }
    }

    #[test]
    fn the_pattern_and_the_parser_agree() {
        let pattern = regex::Regex::new(PATTERN).expect("pattern");
        for text in [
            "30s",
            "500ms",
            "1m30s",
            "2h",
            "1h1m1s1ms",
            "0s",
            "01s",
            "1s1s",
            "30s1m",
            "30",
            "1.5s",
            "s",
            "1ms1s",
            "10m",
        ] {
            assert_eq!(pattern.is_match(text), parse(text).is_ok(), "{text}");
        }
    }
}
