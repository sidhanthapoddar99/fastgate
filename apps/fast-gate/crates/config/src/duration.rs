//! Durations written as text: whole numbers with units, such as `30s`, `500ms` or `1m30s`.

use std::time::Duration;

/// Parses a duration. The error says what is wrong with the text.
pub fn parse(text: &str) -> Result<Duration, String> {
    let mut total = Duration::ZERO;
    let mut rest = text;
    if rest.is_empty() {
        return Err("it is empty".into());
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(format!("expected a number at `{rest}`"));
        }
        let (number, after) = rest.split_at(digits);
        let number: u64 = number
            .parse()
            .map_err(|_| format!("`{number}` is too large"))?;
        let unit_len = after
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(after.len());
        let (unit, next) = after.split_at(unit_len);
        let part = match unit {
            "ms" => Duration::from_millis(number),
            "s" => Duration::from_secs(number),
            "m" => Duration::from_secs(number.saturating_mul(60)),
            "h" => Duration::from_secs(number.saturating_mul(3600)),
            "" => return Err(format!("`{number}` has no unit; add `ms`, `s`, `m` or `h`")),
            other => {
                return Err(format!(
                    "`{other}` is not a unit; use `ms`, `s`, `m` or `h`"
                ));
            }
        };
        total = total
            .checked_add(part)
            .ok_or_else(|| "it is too large".to_owned())?;
        rest = next;
    }
    if total.is_zero() {
        return Err("it must be more than zero".into());
    }
    Ok(total)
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
