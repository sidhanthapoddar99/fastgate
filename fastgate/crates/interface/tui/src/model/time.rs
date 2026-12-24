//! The local clock, days before today, and "2 minutes ago". The offsets from UTC come with the
//! document, because nothing in this crate can ask the system for its time zone.

use fastgate_status::{Part, Status};

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
/// A day of the calendar can have an hour more or less.
pub(crate) const DAY_MS: i64 = 24 * HOUR;

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(crate) struct Time {
    /// From when on, and the minutes ahead of UTC, oldest first. Empty: not known.
    offsets: Vec<(i64, i32)>,
    /// When the document was made.
    pub(crate) at_ms: i64,
}

impl Time {
    pub(crate) fn of(doc: &Status) -> Self {
        let offsets = doc.local.as_ref().and_then(Part::read);
        Self::new(
            offsets.map_or_else(Vec::new, |l| {
                l.offsets.iter().map(|o| (o.from_ms, o.minutes)).collect()
            }),
            i64::try_from(doc.at_ms).unwrap_or(i64::MAX),
        )
    }

    fn new(offsets: Vec<(i64, i32)>, at_ms: i64) -> Self {
        Self { offsets, at_ms }
    }

    /// The time on a local clock, as milliseconds since 1970 began on that clock.
    fn local(&self, ms: i64) -> Option<i64> {
        let last = self.offsets.iter().rev().find(|(from, _)| *from <= ms);
        let (_, minutes) = last.or(self.offsets.first())?;
        ms.checked_add(i64::from(*minutes) * MINUTE)
    }

    fn day(&self, ms: i64) -> Option<i64> {
        Some(self.local(ms)?.div_euclid(DAY_MS))
    }

    /// Days before today, when the document says the local time. `None` for a later day too.
    pub(crate) fn age(&self, ms: i64) -> Option<u32> {
        u32::try_from(self.day(self.at_ms)? - self.day(ms)?).ok()
    }

    /// When the day `days` before today began, so a time at or after it is in those days. Without
    /// local time, that many whole days and today's before now.
    pub(crate) fn since(&self, days: u32) -> i64 {
        let back = || self.at_ms.saturating_sub((i64::from(days) + 1) * DAY_MS) + 1;
        let Some(today) = self.day(self.at_ms) else {
            return back();
        };
        let starts = (today - i64::from(days)) * DAY_MS;
        // The local start less the offset in effect then, found from a first guess.
        let offset = |ms: i64| self.local(ms).map(|local| local - ms);
        let Some(first) = offset(starts) else {
            return back();
        };
        starts - offset(starts - first).unwrap_or(first)
    }

    /// `14:27`.
    pub(crate) fn clock(&self, ms: i64) -> Option<String> {
        let of_day = self.local(ms)?.rem_euclid(DAY_MS);
        Some(format!(
            "{:02}:{:02}",
            of_day / HOUR,
            of_day % HOUR / MINUTE
        ))
    }

    /// `14:32:07`.
    pub(crate) fn seconds(&self, ms: i64) -> Option<String> {
        let second = self.local(ms)?.rem_euclid(MINUTE) / SECOND;
        Some(format!("{}:{second:02}", self.clock(ms)?))
    }

    /// `2 Dec`.
    pub(crate) fn date(&self, ms: i64) -> Option<String> {
        let (month, day) = month_and_day(self.day(ms)?);
        Some(format!("{day} {}", MONTHS[month]))
    }

    /// `14:27` today, `Fri 18:20` this week, else `2 Dec`. Without local time, `3h ago`.
    pub(crate) fn when(&self, ms: i64) -> String {
        let named = || match self.age(ms) {
            Some(0) => self.clock(ms),
            Some(age @ 1..7) => Some(format!("{} {}", self.weekday(age)?, self.clock(ms)?)),
            Some(_) => self.date(ms),
            // Dated after today, because a clock was ahead: the day and the time.
            None => Some(format!("{} {}", self.date(ms)?, self.clock(ms)?)),
        };
        named().unwrap_or_else(|| self.ago_short(ms))
    }

    /// At most 6 cells: `14:27`, `Thu`, `2 Dec`. Without local time, `3h`.
    pub(crate) fn short(&self, ms: i64) -> String {
        let named = || match self.age(ms) {
            Some(0) => self.clock(ms),
            Some(age @ 1..7) => self.weekday(age).map(str::to_owned),
            _ => self.date(ms),
        };
        named().unwrap_or_else(|| self.gone_short(ms))
    }

    /// How long ago in one unit. A time after the document's own is no time ago.
    fn gone(&self, ms: i64) -> (i64, &'static str) {
        let gone = self.at_ms.saturating_sub(ms).max(0);
        match gone {
            0..MINUTE => (gone / SECOND, "second"),
            MINUTE..HOUR => (gone / MINUTE, "minute"),
            HOUR..DAY_MS => (gone / HOUR, "hour"),
            _ => (gone / DAY_MS, "day"),
        }
    }

    /// `3h`.
    fn gone_short(&self, ms: i64) -> String {
        let (n, unit) = self.gone(ms);
        format!("{n}{}", &unit[..1])
    }

    /// `33s ago`, where [`Self::ago`] has no room.
    pub(crate) fn ago_short(&self, ms: i64) -> String {
        match self.gone(ms) {
            (0, _) => "just now".into(),
            _ => format!("{} ago", self.gone_short(ms)),
        }
    }

    /// `2 minutes ago`, against the document's own time. Not before it: `just now`.
    pub(crate) fn ago(&self, ms: i64) -> String {
        match self.gone(ms) {
            (0, _) => "just now".into(),
            (1, unit) => format!("1 {unit} ago"),
            (n, unit) => format!("{n} {unit}s ago"),
        }
    }

    /// `Sat` for a day this many days ago.
    pub(crate) fn weekday(&self, age: u32) -> Option<&'static str> {
        WEEKDAYS.get(self.weekday_place(age)?).copied()
    }

    /// The place in the week of a day this many days ago, from Monday at 0.
    pub(crate) fn weekday_place(&self, age: u32) -> Option<usize> {
        // 1 January 1970 was a Thursday.
        let place = (self.day(self.at_ms)? - i64::from(age) + 3).rem_euclid(7);
        usize::try_from(place).ok()
    }

    /// `Fri 11 Dec` for a day this many days ago.
    pub(crate) fn day_name(&self, age: u32) -> Option<String> {
        let day = self.day(self.at_ms)? - i64::from(age);
        let (month, of_month) = month_and_day(day);
        Some(format!(
            "{} {of_month} {}",
            self.weekday(age)?,
            MONTHS[month]
        ))
    }

    /// `2026-12-12` for a day this many days ago.
    pub(crate) fn day_of(&self, age: u32) -> Option<String> {
        let (year, month, of_month) = date(self.day(self.at_ms)? - i64::from(age));
        Some(format!("{year:04}-{:02}-{of_month:02}", month + 1))
    }

    /// The local hour now, 0 to 23.
    pub(crate) fn hour(&self) -> Option<u8> {
        let of_day = self.local(self.at_ms)?.rem_euclid(DAY_MS);
        u8::try_from(of_day / HOUR).ok()
    }
}

/// The month from 0 and the day of the month, from the days since 1 January 1970.
fn month_and_day(days: i64) -> (usize, i64) {
    let (_, month, day) = date(days);
    (month, day)
}

/// The year, the month from 0 and the day of the month, from the days since 1 January 1970. The
/// years begin in March here, so a leap day is the last day of its year.
fn date(days: i64) -> (i64, usize, i64) {
    const ERA: i64 = 146_097;
    let (era, of_era) = (
        (days + 719_468).div_euclid(ERA),
        (days + 719_468).rem_euclid(ERA),
    );
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let from_march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * from_march + 2) / 5 + 1;
    let month = usize::try_from((from_march + 2) % 12).unwrap_or(0);
    // January and February belong to the year that began in the March before.
    (era * 400 + year + i64::from(month < 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saturday 12 December 2026, 14:32:07 at 5 hours and 30 minutes ahead of UTC.
    const NOW: i64 = 1_797_066_127_000;
    /// 29 March 2026 and 25 October 2026, both at 01:00 UTC.
    const SPRING: i64 = 1_774_746_000_000;
    const AUTUMN: i64 = 1_792_890_000_000;

    fn india() -> Time {
        Time::new(vec![(0, 330)], NOW)
    }

    fn berlin(at_ms: i64) -> Time {
        Time::new(vec![(0, 60), (SPRING, 120), (AUTUMN, 60)], at_ms)
    }

    #[test]
    fn a_time_is_said_shorter_the_further_it_lies_back() {
        let t = india();
        let at = |days: i64, h: i64, m: i64| {
            NOW - (14 * HOUR + 32 * MINUTE + 7 * SECOND) - days * DAY_MS + h * HOUR + m * MINUTE
        };
        assert_eq!(t.seconds(NOW).as_deref(), Some("14:32:07"));
        assert_eq!(t.when(at(0, 14, 27)), "14:27");
        assert_eq!(t.when(at(1, 18, 20)), "Fri 18:20");
        assert_eq!(t.when(at(6, 0, 0)), "Sun 00:00");
        assert_eq!(t.when(at(7, 23, 59)), "5 Dec");
        assert_eq!(t.when(at(-1, 9, 5)), "13 Dec 09:05", "a clock was ahead");
        assert_eq!(t.short(at(2, 9, 0)), "Thu");
        assert_eq!(t.short(at(10, 9, 0)), "2 Dec");
        assert_eq!(t.weekday(0), Some("Sat"));
        assert_eq!(t.age(at(0, 0, 0)), Some(0));
        assert_eq!(t.age(at(0, 0, 0) - 1), Some(1));
    }

    #[test]
    fn a_day_so_many_days_ago_has_its_date_across_months_years_and_leap_days() {
        let of = |age| india().day_of(age);
        assert_eq!(of(0).as_deref(), Some("2026-12-12"));
        assert_eq!(of(6).as_deref(), Some("2026-12-06"));
        assert_eq!(of(12).as_deref(), Some("2026-11-30"));
        assert_eq!(of(346).as_deref(), Some("2025-12-31"));
        // 2024 had 366 days.
        assert_eq!(of(346 + 365 + 306).as_deref(), Some("2024-02-29"));
    }

    #[test]
    fn a_day_of_23_and_a_day_of_25_hours_are_one_day_each() {
        // The evening after each change, at 22:00 local time.
        for (change, hours) in [(SPRING, 19), (AUTUMN, 20)] {
            let t = berlin(change + hours * HOUR);
            assert_eq!(t.clock(change + hours * HOUR).as_deref(), Some("22:00"));
            let midnight = change - if change == SPRING { 2 } else { 3 } * HOUR;
            assert_eq!(t.clock(midnight).as_deref(), Some("00:00"));
            assert_eq!(t.age(midnight), Some(0), "the day began at midnight");
            assert_eq!(t.age(midnight - 1), Some(1));
            assert_eq!(t.age(midnight - DAY_MS), Some(1));
            assert_eq!(t.age(midnight - 6 * DAY_MS), Some(6));
        }
        let t = berlin(SPRING);
        assert_eq!(t.clock(SPRING - 1).as_deref(), Some("01:59"));
        assert_eq!(t.clock(SPRING).as_deref(), Some("03:00"));
    }

    #[test]
    fn without_local_time_no_clock_and_no_day_is_invented() {
        let t = Time::new(Vec::new(), NOW);
        assert_eq!(t.clock(NOW), None);
        assert_eq!(t.age(NOW), None);
        assert_eq!(t.weekday(0), None);
        assert_eq!(t.when(NOW - 3 * HOUR), "3h ago");
        assert_eq!(t.short(NOW - 3 * HOUR), "3h");
    }

    #[test]
    fn ago_names_one_unit() {
        let t = india();
        let ago = |ms: i64| t.ago(NOW - ms);
        assert_eq!(ago(400), "just now");
        assert_eq!(ago(-5 * SECOND), "just now");
        assert_eq!(ago(MINUTE), "1 minute ago");
        assert_eq!(ago(2 * MINUTE + 30 * SECOND), "2 minutes ago");
        assert_eq!(ago(50 * HOUR), "2 days ago");
        let short = |ms: i64| t.ago_short(NOW - ms);
        assert_eq!(short(33 * SECOND), "33s ago");
        assert_eq!(short(400), "just now");
    }

    #[test]
    fn dates_are_right_around_a_leap_day_and_a_new_year() {
        let utc = Time::new(vec![(0, 0)], NOW);
        // 29 February 2024, 1 March 2024, 31 December 2026, 1 January 2027.
        let read = [
            (19_782, "29 Feb"),
            (19_783, "1 Mar"),
            (20_818, "31 Dec"),
            (20_819, "1 Jan"),
        ];
        for (day, text) in read {
            assert_eq!(utc.date(day * DAY_MS).as_deref(), Some(text));
        }
    }

    /// A run is in the range when it ended on or after `since`: the same as by its day's age.
    #[test]
    fn since_is_where_the_ages_of_a_range_begin() {
        for time in [
            india(),
            berlin(AUTUMN + 3 * DAY_MS),
            berlin(SPRING + 2 * DAY_MS),
        ] {
            for days in [0, 2, 3, 6, 29] {
                let since = time.since(days);
                let ages = (time.age(since), time.age(since - 1));
                assert_eq!(ages, (Some(days), Some(days + 1)), "{days} days back");
            }
        }
        let unknown = Time::new(Vec::new(), NOW);
        let since = unknown.since(6);
        assert!(NOW - since < 7 * DAY_MS && NOW - (since - 1) >= 7 * DAY_MS);
    }
}
