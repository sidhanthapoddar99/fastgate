//! Today and the local clock over the kept commands, as SQL that gives a command's local day and
//! hour with integer sums. Asking SQLite's `localtime` for every command costs about as much as the
//! whole rest of the read; the clock changes a few times a year, so its offsets are asked once.

use crate::commands::read::Today;
use crate::local_time::{Offset, offsets};
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::Connection;
use std::fmt::Write;

pub(super) const DAY_MS: i64 = 86_400_000;
pub(super) const HOUR_MS: i64 = 3_600_000;

pub(super) struct Clock {
    pub(super) today: Today,
    /// Today as days since 1970-01-01 on the local calendar.
    pub(super) today_number: i64,
    /// Commands that started at or after this are later than today, and are not read.
    pub(super) before_ms: i64,
    offsets: Vec<Offset>,
}

impl Clock {
    pub(super) fn read(conn: &Connection, now_ms: i64) -> fastgate_diag::Result<Self> {
        let failed = |e: rusqlite::Error| {
            let cause = format!("reading today and the oldest kept command failed: {e}");
            Diagnostic::error(&code::STORE_OPEN, cause).boxed()
        };
        let (today, today_number, oldest) = conn
            .query_row(
                "SELECT date(?1, 'unixepoch', 'localtime'),
                   1000 * unixepoch(?1, 'unixepoch', 'localtime', 'start of day', 'utc'),
                   1000 * unixepoch(?1, 'unixepoch', 'localtime', 'start of day', '+1 day', 'utc'),
                   unixepoch(?1, 'unixepoch', 'localtime', 'start of day') / 86400,
                   (SELECT min(started_ms) FROM command_run)",
                [now_ms.div_euclid(1000)],
                |row| {
                    let today = Today {
                        day: row.get(0)?,
                        starts_ms: row.get(1)?,
                        ends_ms: row.get(2)?,
                    };
                    Ok((today, row.get(3)?, row.get::<_, Option<i64>>(4)?))
                },
            )
            .map_err(failed)?;
        let from = oldest.unwrap_or(today.starts_ms).min(today.starts_ms);
        Ok(Self {
            before_ms: today.ends_ms,
            offsets: offsets(from, today.ends_ms.saturating_add(DAY_MS))?,
            today,
            today_number,
        })
    }

    /// SQL for the local time of the UTC milliseconds in `column`: the column plus the offset in
    /// force then.
    pub(super) fn local(&self, column: &str) -> String {
        let minutes = |o: &Offset| i64::from(o.minutes) * 60_000;
        let Some((first, changes)) = self.offsets.split_first() else {
            return column.to_owned();
        };
        if changes.is_empty() {
            return format!("({column} + {})", minutes(first));
        }
        let mut sql = format!("({column} + CASE");
        for change in changes.iter().rev() {
            let _ = write!(
                sql,
                " WHEN {column} >= {} THEN {}",
                change.from_ms,
                minutes(change)
            );
        }
        let _ = write!(sql, " ELSE {} END)", minutes(first));
        sql
    }
}
