//! Numbers as the compact run views write them: short, unpadded, and `unknown` for a value the run
//! could not estimate, never 0.

/// A duration in milliseconds in the one shape every view uses, or `unknown`.
pub(crate) fn millis(ms: Option<u64>) -> String {
    ms.map_or_else(|| "unknown".to_owned(), fastgate_base::format::duration)
}

/// `1,203`.
pub(crate) fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `1st`, `2nd`, `3rd`, `4th`, `11th`, `21st`.
pub(crate) fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short_and_unpadded() {
        assert_eq!(millis(Some(102_400)), "1m42s");
        assert_eq!(millis(Some(38_000)), "38s");
        assert_eq!(millis(Some(3_000)), "3.0s");
        assert_eq!(millis(Some(400)), "400ms");
        assert_eq!(millis(Some(3_720_000)), "1h02m");
        assert_eq!(millis(None), "unknown");
        assert_eq!(
            [count(7), count(1_203), count(1_000_000)],
            ["7", "1,203", "1,000,000"]
        );
        assert_eq!(
            [ordinal(1), ordinal(2), ordinal(3), ordinal(11), ordinal(22)],
            ["1st", "2nd", "3rd", "11th", "22nd"]
        );
    }
}
