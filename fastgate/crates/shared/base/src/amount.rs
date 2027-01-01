//! Shares of the machine written as text: a thread count such as `8`, a memory size such as
//! `16GiB` or `1.5GiB`, or a percentage such as `25%`.

use serde::{Deserialize, Serialize};

/// A share of something whose size is known only on the machine: a percentage of it, or a count
/// of its units (threads or bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Amount {
    /// A whole percentage, 0 to 100.
    Percent(u8),
    /// A count of threads, or of bytes.
    Count(u64),
}

impl Amount {
    /// The amount out of `total`. A percentage rounds up, so a share above zero is never nothing.
    pub fn of(self, total: u64) -> u64 {
        match self {
            Self::Percent(p) => (u128::from(total) * u128::from(p)).div_ceil(100) as u64,
            Self::Count(n) => n,
        }
    }
}

/// The free space that each disk keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct DiskFloor {
    #[serde(rename = "floor")]
    share: Amount,
    /// The most that it comes to, however large the disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at_most: Option<u64>,
}

impl DiskFloor {
    /// The one that holds when nobody sets one. 5% of a large disk is far more than a run writes, so
    /// there it stops at 40 GiB.
    pub const NORMAL: Self = Self {
        share: Amount::Percent(5),
        at_most: Some(40 << 30),
    };

    /// The bytes that stay free on a disk of `total` bytes.
    pub fn of(self, total: u64) -> u64 {
        self.share.of(total).min(self.at_most.unwrap_or(u64::MAX))
    }
}

/// What somebody set counts as written, on a disk of any size.
impl From<Amount> for DiskFloor {
    fn from(share: Amount) -> Self {
        Self {
            share,
            at_most: None,
        }
    }
}

/// The form of a thread count, for the schema and the loader alike.
pub const THREADS_PATTERN: &str = r"^((100|[1-9]?[0-9])%|0|[1-9][0-9]*)$";

/// The form of a memory size.
pub const MEMORY_PATTERN: &str =
    r"^((100|[1-9]?[0-9])%|(0|[1-9][0-9]*)(\.[0-9]+)?(KiB|MiB|GiB|TiB))$";

/// What an amount counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Threads,
    Memory,
    /// A percentage only.
    Percent,
}

/// Parses an amount of `unit`. The error says what is wrong with the text.
pub fn parse(text: &str, unit: Unit) -> Result<Amount, String> {
    if let Some(number) = text.strip_suffix('%') {
        return percent(number).map(Amount::Percent);
    }
    match unit {
        Unit::Percent => Err("write a whole percentage, such as `15%`".into()),
        Unit::Threads => whole(text).map(Amount::Count),
        Unit::Memory => bytes(text).map(Amount::Count),
    }
}

fn percent(number: &str) -> Result<u8, String> {
    match whole(number) {
        Ok(n) if n <= 100 => Ok(n as u8),
        Ok(_) => Err("a percentage is at most 100%".into()),
        Err(_) => Err("a percentage is a whole number from 0 to 100, such as `25%`".into()),
    }
}

/// A whole number with no sign, no leading zero and no other character.
fn whole(text: &str) -> Result<u64, String> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return Err(format!("`{text}` is not a whole number, such as `8`"));
    }
    text.parse().map_err(|_| "it is too large".to_owned())
}

const UNITS: [(&str, u32); 4] = [("KiB", 10), ("MiB", 20), ("GiB", 30), ("TiB", 40)];

/// A size such as `16GiB` or `1.5GiB`, in bytes, rounded down to a whole byte.
fn bytes(text: &str) -> Result<u64, String> {
    let Some((number, shift)) = UNITS
        .iter()
        .find_map(|(u, s)| text.strip_suffix(u).map(|n| (n, *s)))
    else {
        return Err(
            "write a number and a unit, `KiB`, `MiB`, `GiB` or `TiB`, such as `16GiB`".into(),
        );
    };
    let (int, frac) = number.split_once('.').unwrap_or((number, ""));
    if number.ends_with('.') || (number.contains('.') && frac.is_empty()) {
        return Err(format!("`{number}` is not a number, such as `1.5`"));
    }
    let int = whole(int)?;
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("`{number}` is not a number, such as `1.5`"));
    }
    let unit = 1u128 << shift;
    let frac = &frac[..frac.len().min(12)];
    let numerator: u128 = frac.parse().unwrap_or(0);
    let total = u128::from(int) * unit + numerator * unit / 10u128.pow(frac.len() as u32);
    u64::try_from(total).map_err(|_| "it is too large".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_percentages_and_counts_parse() {
        assert_eq!(parse("16GiB", Unit::Memory), Ok(Amount::Count(16 << 30)));
        assert_eq!(parse("1.5GiB", Unit::Memory), Ok(Amount::Count(3 << 29)));
        assert_eq!(parse("512MiB", Unit::Memory), Ok(Amount::Count(512 << 20)));
        assert_eq!(parse("25%", Unit::Memory), Ok(Amount::Percent(25)));
        assert_eq!(parse("8", Unit::Threads), Ok(Amount::Count(8)));
        assert_eq!(parse("0", Unit::Threads), Ok(Amount::Count(0)));
        assert_eq!(parse("100%", Unit::Percent), Ok(Amount::Percent(100)));
    }

    #[test]
    fn malformed_text_is_refused_with_a_reason() {
        for (text, unit) in [
            ("16G", Unit::Memory),
            ("16", Unit::Memory),
            ("1.GiB", Unit::Memory),
            (".5GiB", Unit::Memory),
            ("1.5.5GiB", Unit::Memory),
            ("101%", Unit::Threads),
            ("-1", Unit::Threads),
            ("08", Unit::Threads),
            ("8", Unit::Percent),
            ("2.5%", Unit::Percent),
            ("", Unit::Threads),
            ("99999999999999999999TiB", Unit::Memory),
        ] {
            assert!(parse(text, unit).is_err(), "{text:?} {unit:?}");
        }
    }

    #[test]
    fn the_patterns_agree_with_the_parser() {
        let check = |pattern: &str, unit: Unit, texts: &[&str]| {
            let re = regex::Regex::new(pattern).expect("pattern");
            for t in texts {
                assert_eq!(
                    re.is_match(t),
                    parse(t, unit).is_ok(),
                    "{t:?} against {pattern}"
                );
            }
        };
        let texts = [
            "8", "0", "08", "25%", "100%", "101%", "1.5GiB", "16GiB", "1.GiB", "16G", "2.5%", "",
        ];
        check(THREADS_PATTERN, Unit::Threads, &texts);
        check(MEMORY_PATTERN, Unit::Memory, &texts);
    }

    #[test]
    fn a_share_rounds_up_and_a_count_stands() {
        assert_eq!(Amount::Percent(25).of(32), 8);
        assert_eq!(Amount::Percent(15).of(24), 4);
        assert_eq!(Amount::Percent(0).of(24), 0);
        assert_eq!(Amount::Count(3).of(24), 3);
    }

    /// 5% of a disk of 2 TB is 100 GB, which stopped every run of a machine that had 75 GiB free.
    #[test]
    fn the_normal_disk_floor_has_a_limit_and_a_set_one_has_none() {
        const TB: u64 = 1_000_000_000_000;
        assert_eq!(DiskFloor::NORMAL.of(TB / 5), TB / 100);
        assert_eq!(DiskFloor::NORMAL.of(2 * TB), 40 << 30);
        assert_eq!(DiskFloor::from(Amount::Percent(5)).of(2 * TB), TB / 10);
        assert_eq!(DiskFloor::from(Amount::Count(60 << 30)).of(TB), 60 << 30);
    }
}
