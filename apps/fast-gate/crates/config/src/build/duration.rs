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

/// Parses a duration. The error says what is wrong with the text.
pub fn parse(text: &str) -> Result<Duration, String> {
    if text.is_empty() {
        return Err("it is empty".into());
    }
    let mut total = Duration::ZERO;
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(format!("expected a number at `{rest}`"));
        }
        let (number, after) = rest.split_at(digits);
        let unit_len = after
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(after.len());
        let (unit, next) = after.split_at(unit_len);
        total = total
            .checked_add(part(number, unit)?)
            .ok_or_else(|| "it is too large".to_owned())?;
        rest = next;
    }
    if total.is_zero() {
        return Err("it must be more than zero".into());
    }
    Ok(total)
}

/// One number and its unit.
fn part(number: &str, unit: &str) -> Result<Duration, String> {
    let n: u64 = number
        .parse()
        .map_err(|_| format!("`{number}` is too large"))?;
    match unit {
        "ms" => Ok(Duration::from_millis(n)),
        "s" => Ok(Duration::from_secs(n)),
        "m" => Ok(Duration::from_secs(n.saturating_mul(60))),
        "h" => Ok(Duration::from_secs(n.saturating_mul(3600))),
        "" => Err(format!("`{n}` has no unit; add `ms`, `s`, `m` or `h`")),
        other => Err(format!(
            "`{other}` is not a unit; use `ms`, `s`, `m` or `h`"
        )),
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
            ("0s", "more than zero"),
            ("99999999999999999999s", "too large"),
        ] {
            let err = parse(text).expect_err(text);
            assert!(err.contains(why), "{text}: {err}");
        }
    }
}
