//! `[[skip]]`: one case that its target leaves out until a day the project names.

use crate::config::de::{DATE, Sourced};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::time::SystemTime;

/// One case the project leaves out until a day it names. Every run that would have run the case
/// says so, with the reason and the day.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SkipDef {
    /// The case's whole ID, exactly as fastgate prints it. No part of a name and no pattern.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub case: Sourced<String>,
    /// The target the case is in. It may be left out when the project has one test target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Sourced<String>>,
    /// Why the case does not run. Every run prints it.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reason: Sourced<String>,
    /// The day from which the case runs again, such as `2027-03-01`. The day begins at 00:00 UTC
    /// on every machine.
    pub until: Sourced<EndDate>,
    /// Who brings the case back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Sourced<String>>,
}

/// A day, which begins at 00:00 UTC so that every machine agrees on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EndDate {
    year: u16,
    month: u8,
    day: u8,
}

impl EndDate {
    /// The day `text` names as `YYYY-MM-DD`, or `None` when the calendar has no such day.
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let digits = |range: std::ops::Range<usize>| {
            let part = &bytes[range];
            let all = part.iter().all(u8::is_ascii_digit);
            all.then(|| part.iter().fold(0, |n, d| n * 10 + u16::from(d - b'0')))
        };
        let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
        let days = days_of(year, month)?;
        (1..=days).contains(&day).then_some(Self {
            year,
            month: u8::try_from(month).ok()?,
            day: u8::try_from(day).ok()?,
        })
    }

    /// The day at `now` in UTC, or `None` for a clock that no date here can name.
    pub fn at(now: SystemTime) -> Option<Self> {
        let since = now.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        let mut left = since.as_secs() / 86_400;
        for year in 1970..=9999 {
            for month in 1..=12 {
                let days = u64::from(days_of(year, month)?);
                if left < days {
                    return Some(Self {
                        year,
                        month: u8::try_from(month).ok()?,
                        day: u8::try_from(left + 1).ok()?,
                    });
                }
                left -= days;
            }
        }
        None
    }
}

/// How many days a month has, or `None` when no month has the number.
fn days_of(year: u16, month: u16) -> Option<u16> {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    Some(match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    })
}

impl fmt::Display for EndDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl Serialize for EndDate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for EndDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = EndDate;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a day such as 2027-03-01")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
                EndDate::parse(text)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Str(text), &self))
            }

            fn visit_newtype_struct<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_str(self)
            }
        }

        deserializer.deserialize_newtype_struct(DATE, Visitor)
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for EndDate {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "EndDate".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "format": "date",
            "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_days_of_the_calendar_are_dates() {
        for good in ["2027-03-01", "2028-02-29", "2000-02-29", "1999-12-31"] {
            assert_eq!(EndDate::parse(good).expect(good).to_string(), good);
        }
        for bad in [
            "2027-02-29",
            "2100-02-29",
            "2027-04-31",
            "2027-13-01",
            "2027-00-10",
            "2027-01-00",
            "2027-1-1",
            "27-01-01",
            "2027/01/01",
            "2027-01-01T00:00:00Z",
            "tomorrow",
            "",
            "２027-1-1",
        ] {
            assert_eq!(EndDate::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_day_begins_at_midnight_utc() {
        let at = |secs| {
            let now = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            EndDate::at(now).expect("a day").to_string()
        };
        assert_eq!(at(0), "1970-01-01");
        assert_eq!(at(951_782_399), "2000-02-28");
        assert_eq!(at(951_782_400), "2000-02-29");
        assert_eq!(at(1_803_859_199), "2027-02-28");
        assert_eq!(at(1_803_859_200), "2027-03-01");
        assert!(EndDate::parse("2027-03-01") > EndDate::parse("2027-02-28"));
    }
}
