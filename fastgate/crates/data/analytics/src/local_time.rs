//! The local clock's distance from UTC over a span of time. SQLite asks the system, because no
//! other dependency knows the time zone, and the answer needs no store: the connection holds
//! nothing and lives in memory.

use fastgate_diag::{Diagnostic, codes};
use rusqlite::{Connection, OptionalExtension};

const HOUR_MS: i64 = 60 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

/// From this moment until the next one, the local clock is this many minutes ahead of UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offset {
    pub from_ms: i64,
    pub minutes: i32,
}

/// The offset at `from_ms` and each change of it up to `to_ms`, oldest first.
pub fn offsets(from_ms: i64, to_ms: i64) -> fastgate_diag::Result<Vec<Offset>> {
    let conn = Connection::open_in_memory().map_err(|e| failed(&e))?;
    let mut ask = conn
        .prepare("SELECT (unixepoch(?1, 'unixepoch', 'localtime') - ?1) / 60")
        .map_err(|e| failed(&e))?;
    changes(from_ms, to_ms, |ms| {
        ask.query_row([ms.div_euclid(1000)], |row| row.get(0))
    })
    .map_err(|e| failed(&e).into())
}

/// The local date and time of `ms` as `20261219-143207`, for a file's name that sorts by time.
pub fn stamp(ms: i64) -> fastgate_diag::Result<String> {
    let conn = Connection::open_in_memory().map_err(|e| failed(&e))?;
    conn.query_row(
        "SELECT strftime('%Y%m%d-%H%M%S', ?1, 'unixepoch', 'localtime')",
        [ms.div_euclid(1000)],
        |row| row.get(0),
    )
    .map_err(|e| failed(&e).into())
}

/// The local date and time of `ms` as `2026-12-19 14:32`, for a person.
pub fn minute(ms: i64) -> fastgate_diag::Result<String> {
    let conn = Connection::open_in_memory().map_err(|e| failed(&e))?;
    conn.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', 'localtime')",
        [ms.div_euclid(1000)],
        |row| row.get(0),
    )
    .map_err(|e| failed(&e).into())
}

/// The start of the local day that `date` names as `2026-12-19`, and the start of the next one,
/// which a change of the clock can bring 23 or 25 hours later. `None`: no day is named so.
pub fn day(date: &str) -> fastgate_diag::Result<Option<(i64, i64)>> {
    let conn = Connection::open_in_memory().map_err(|e| failed(&e))?;
    // SQLite reads the 31st of a short month as a day of the next one, and other forms too.
    conn.query_row(
        "SELECT unixepoch(?1, 'utc') * 1000, unixepoch(?1, '+1 day', 'utc') * 1000
         WHERE date(?1, '+0 days') = ?1",
        [date],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(|e| failed(&e).into())
}

/// A local day: its name, such as `2026-12-19`, where it starts and where the next one does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    pub name: String,
    pub from_ms: i64,
    pub until_ms: i64,
}

/// Every local day from the one that holds the first of these moments to the one that holds the
/// second, oldest first.
pub fn days(first_ms: i64, last_ms: i64) -> fastgate_diag::Result<Vec<Day>> {
    let conn = Connection::open_in_memory().map_err(|e| failed(&e))?;
    let read = || -> rusqlite::Result<Vec<Day>> {
        let mut ask = conn.prepare(
            "WITH RECURSIVE days(day) AS (
               SELECT date(?1, 'unixepoch', 'localtime')
               UNION ALL
               SELECT date(day, '+1 day') FROM days
               WHERE day < date(?2, 'unixepoch', 'localtime'))
             SELECT day, unixepoch(day, 'utc') * 1000, unixepoch(day, '+1 day', 'utc') * 1000
             FROM days",
        )?;
        let seconds = [first_ms, last_ms].map(|ms| ms.div_euclid(1000));
        let day = |row: &rusqlite::Row<'_>| {
            Ok(Day {
                name: row.get(0)?,
                from_ms: row.get(1)?,
                until_ms: row.get(2)?,
            })
        };
        ask.query_map(seconds, day)?.collect()
    };
    read().map_err(|e| failed(&e).into())
}

fn failed(e: &rusqlite::Error) -> Diagnostic {
    Diagnostic::error(
        &codes::home::STORE_OPEN,
        format!("the local time could not be asked: {e}"),
    )
}

/// Looks every twelve hours and narrows each change down to its minute. No zone changes its clock
/// twice in half a day.
fn changes<E>(
    from_ms: i64,
    to_ms: i64,
    mut offset_at: impl FnMut(i64) -> Result<i32, E>,
) -> Result<Vec<Offset>, E> {
    let mut last = Offset {
        from_ms,
        minutes: offset_at(from_ms)?,
    };
    let mut found = vec![last];
    let mut at = from_ms;
    while at < to_ms {
        let next = at.saturating_add(12 * HOUR_MS).min(to_ms);
        let minutes = offset_at(next)?;
        if minutes != last.minutes {
            let (mut before, mut after) = (at, next);
            while after - before > MINUTE_MS {
                let middle = before + (after - before) / 2;
                if offset_at(middle)? == last.minutes {
                    before = middle;
                } else {
                    after = middle;
                }
            }
            last = Offset {
                // Clocks change on a whole minute.
                from_ms: after.div_euclid(MINUTE_MS) * MINUTE_MS,
                minutes,
            };
            found.push(last);
        }
        at = next;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: i64 = 24 * HOUR_MS;
    /// 29 March 2026, 01:00 UTC, and 25 October 2026, 01:00 UTC.
    const SPRING: i64 = 1_774_746_000_000;
    const AUTUMN: i64 = 1_792_890_000_000;

    fn berlin(ms: i64) -> Result<i32, ()> {
        Ok(if (SPRING..AUTUMN).contains(&ms) {
            120
        } else {
            60
        })
    }

    #[test]
    fn both_clock_changes_of_a_year_are_found_to_the_minute() {
        let from = SPRING - 50 * DAY_MS - 1234;
        let found = changes(from, AUTUMN + 10 * DAY_MS, berlin).unwrap();
        let want = [(from, 60), (SPRING, 120), (AUTUMN, 60)]
            .map(|(from_ms, minutes)| Offset { from_ms, minutes });
        assert_eq!(found, want);
    }

    #[test]
    fn a_zone_that_never_changes_is_one_row() {
        let found = changes(0, 400 * DAY_MS, |_| Ok::<_, ()>(330)).unwrap();
        assert_eq!(
            found,
            [Offset {
                from_ms: 0,
                minutes: 330
            }]
        );
    }

    #[test]
    fn the_offsets_give_the_day_that_the_system_names() {
        let to = SPRING;
        let from = to - 200 * DAY_MS;
        let found = offsets(from, to).unwrap();
        let conn = Connection::open_in_memory().unwrap();
        for step in 0..200 {
            let ms = from + step * DAY_MS + step * 7 * MINUTE_MS;
            let minutes = found
                .iter()
                .rev()
                .find(|o| o.from_ms <= ms)
                .unwrap()
                .minutes;
            let days: (String, String) = conn
                .query_row(
                    "SELECT datetime(?1, 'unixepoch', 'localtime'), datetime(?1 + ?2, 'unixepoch')",
                    [ms / 1000, i64::from(minutes) * 60],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(days.0, days.1);
        }
    }

    #[test]
    fn a_day_starts_at_midnight_and_ends_where_the_next_one_starts() {
        let (start, end) = day("2026-12-19").expect("asked").expect("a day");
        let read = |ms| super::stamp(ms).expect("asked");
        assert_eq!(read(start), "20261219-000000");
        assert_eq!(read(end), "20261220-000000");
        assert_eq!(read(end - 1000), "20261219-235959");
        for none in ["2026-02-31", "2026-13-01", "20261219", "now", "", "12:00"] {
            assert_eq!(day(none).expect("asked"), None, "{none}");
        }
    }

    #[test]
    fn the_days_of_a_stretch_have_no_gap_and_hold_both_its_ends() {
        let (first, last) = (SPRING - 3 * DAY_MS, AUTUMN + 3 * DAY_MS);
        let days = super::days(first, last).expect("asked");
        assert!((days[0].from_ms..days[0].until_ms).contains(&first));
        let end = days.last().expect("a day");
        assert!((end.from_ms..end.until_ms).contains(&last));
        for pair in days.windows(2) {
            assert_eq!(pair[0].until_ms, pair[1].from_ms, "{pair:?}");
        }
        for one in [&days[0], &days[100]] {
            let same = day(&one.name).expect("asked");
            assert_eq!(same, Some((one.from_ms, one.until_ms)));
        }
        assert_eq!(super::days(first, first).expect("asked"), [days[0].clone()]);
    }

    #[test]
    fn a_stamp_is_the_local_date_and_time_in_digits() {
        let stamp = super::stamp(1_797_689_188_443).expect("asked");
        assert_eq!(stamp.len(), 15, "{stamp}");
        assert!(stamp.starts_with("2026"), "{stamp}");
        assert_eq!(stamp.as_bytes()[8], b'-', "{stamp}");
    }
}
