//! The bytes a whole disk took each day, from readings of the kernel's counter.
//!
//! The counter starts at zero at boot. A reading is added to the day it is made on, from the
//! reading before it. Writes nobody can place, such as those between the last reading and a
//! restart, are left out and the day is marked partial, so its bytes are a floor.

use super::{DiskDay, KEEP_DAYS, Today};
use crate::timings::clamp;
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// One reading of a disk's counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskReading {
    /// A name that stays with the disk across restarts.
    pub disk: String,
    /// The kernel's ID of this boot.
    pub boot: String,
    pub booted_ms: i64,
    pub read_ms: i64,
    /// Bytes written since boot.
    pub counter: u64,
}

/// The newest reading of a disk that was written down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Last {
    pub disk: String,
    pub day: String,
    pub boot: String,
    pub counter: i64,
    pub read_ms: i64,
}

impl Last {
    /// Whether `now` is an older reading than this one: two runs that end together can write theirs
    /// in the other order. The counter only grows within one boot, so a lower one is older whatever
    /// its time says, because its moment is taken apart from it and a clock can be set back.
    fn is_after(&self, now: &DiskReading) -> bool {
        let counter = clamp(now.counter);
        self.boot == now.boot
            && (counter < self.counter || counter == self.counter && now.read_ms <= self.read_ms)
    }

    /// Whether a lower counter came so much later that two runs ending together cannot explain it.
    /// The disk was attached again, and what it took since the last reading is missing from the
    /// day. Counting goes on from the new counter.
    fn began_anew(&self, now: &DiskReading) -> bool {
        self.is_after(now) && now.read_ms > self.read_ms.saturating_add(TOGETHER_MS)
    }
}

/// How far apart two runs that end together can write their readings.
const TOGETHER_MS: i64 = 60_000;

/// What a reading adds to its day.
struct Added {
    bytes: i64,
    since_ms: i64,
    partial: bool,
}

/// What a disk took today up to `now`, as [`add`] would count it, so a view agrees with the next
/// command's record. `kept` is the disk's row of today, when it has one.
pub fn so_far(
    last: Option<&Last>,
    kept: Option<&DiskDay>,
    today: &Today,
    now: &DiskReading,
) -> DiskDay {
    if let Some(last) = last.filter(|last| last.is_after(now)) {
        let mut day = kept.cloned().unwrap_or_else(|| DiskDay {
            age: 0,
            day: today.day.clone(),
            disk: now.disk.clone(),
            bytes: 0,
            since_ms: now.read_ms,
            partial: true,
        });
        day.partial |= last.began_anew(now);
        return day;
    }
    let added = added(now, last, &today.day, now.booted_ms >= today.starts_ms);
    DiskDay {
        age: 0,
        day: today.day.clone(),
        disk: now.disk.clone(),
        bytes: kept
            .map_or(0, |day| day.bytes)
            .saturating_add(added.bytes.unsigned_abs()),
        since_ms: kept.map_or(added.since_ms, |day| day.since_ms),
        partial: added.partial || kept.is_some_and(|day| day.partial),
    }
}

pub(super) fn add(tx: &Transaction<'_>, reading: &DiskReading) -> rusqlite::Result<()> {
    let last = tx
        .prepare_cached("SELECT disk, day, boot, counter, read_ms FROM disk_last WHERE disk = ?1")?
        .query_row([&reading.disk], last_row)
        .optional()?;
    let today = day_of(tx, reading.read_ms)?;
    if let Some(last) = last.as_ref().filter(|last| last.is_after(reading)) {
        if last.began_anew(reading) {
            let nothing = Added {
                bytes: 0,
                since_ms: reading.read_ms,
                partial: true,
            };
            put(tx, &reading.disk, &today, &nothing)?;
            put_last(tx, reading, &today)?;
        }
        return Ok(());
    }
    let booted_today = day_of(tx, reading.booted_ms)? == today;
    let added = added(reading, last.as_ref(), &today, booted_today);
    if let Some(l) = last.filter(|l| l.boot != reading.boot && l.day != today) {
        tx.execute(
            "UPDATE disk_day SET partial = 1 WHERE disk = ?1 AND day = ?2",
            params![reading.disk, l.day],
        )?;
    }
    put(tx, &reading.disk, &today, &added)?;
    put_last(tx, reading, &today)?;
    // Counted apart up to today and after it, as the days of the commands are.
    tx.prepare_cached(
        "DELETE FROM disk_day WHERE disk = ?1 AND (
           day < (SELECT day FROM disk_day WHERE disk = ?1 AND day <= ?2
             ORDER BY day DESC LIMIT 1 OFFSET ?3)
           OR (day > ?2 AND day < (SELECT day FROM disk_day WHERE disk = ?1 AND day > ?2
             ORDER BY day DESC LIMIT 1 OFFSET ?3)))",
    )?
    .execute(params![reading.disk, today, KEEP_DAYS - 1])?;
    Ok(())
}

fn put_last(tx: &Transaction<'_>, reading: &DiskReading, today: &str) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO disk_last (disk, day, boot, counter, read_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        reading.disk,
        today,
        reading.boot,
        clamp(reading.counter),
        reading.read_ms,
    ])?;
    Ok(())
}

fn put(tx: &Transaction<'_>, disk: &str, day: &str, added: &Added) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO disk_day (disk, day, bytes, since_ms, partial) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (disk, day) DO UPDATE SET bytes = bytes + excluded.bytes,
           partial = max(partial, excluded.partial)",
    )?
    .execute(params![
        disk,
        day,
        added.bytes,
        added.since_ms,
        added.partial
    ])?;
    Ok(())
}

/// A row of `disk_last`, with its columns in the order [`Last`] has them.
pub(super) fn last_row(row: &Row<'_>) -> rusqlite::Result<Last> {
    Ok(Last {
        disk: row.get(0)?,
        day: row.get(1)?,
        boot: row.get(2)?,
        counter: row.get(3)?,
        read_ms: row.get(4)?,
    })
}

fn added(reading: &DiskReading, last: Option<&Last>, today: &str, booted_today: bool) -> Added {
    let counter = clamp(reading.counter);
    let since_boot = |partial| Added {
        bytes: counter,
        since_ms: reading.booted_ms,
        partial,
    };
    match last {
        // The first reading of a disk that was started today covers the whole of its day. One
        // started earlier cannot say what came before midnight, so counting begins here.
        None if booted_today => since_boot(false),
        None => Added {
            bytes: 0,
            since_ms: reading.read_ms,
            partial: false,
        },
        Some(l) if l.boot != reading.boot => since_boot(l.day == today),
        // A last reading dated after this one was made with the clock ahead. What it counted is
        // under a day that has not come, so today is a floor.
        Some(l) => Added {
            bytes: counter - l.counter,
            since_ms: l.read_ms.min(reading.read_ms),
            partial: l.day.as_str() > today,
        },
    }
}

/// The day on this computer's calendar, as `YYYY-MM-DD`.
pub(super) fn day_of(tx: &Transaction<'_>, at_ms: i64) -> rusqlite::Result<String> {
    tx.prepare_cached("SELECT date(?1 / 1000, 'unixepoch', 'localtime')")?
        .query_row([at_ms], |row| row.get(0))
}
