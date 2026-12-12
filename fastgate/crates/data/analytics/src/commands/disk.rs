//! The bytes a whole disk took each day, from readings of the kernel's counter.
//!
//! The counter starts at zero at boot. A reading is added to the day it is made on, from the
//! reading before it. Writes nobody can place, such as those between the last reading and a
//! restart, are left out and the day is marked partial, so its bytes are a floor.

use super::{DiskDay, KEEP_DAYS, Today};
use crate::timings::clamp;
use rusqlite::{OptionalExtension, Transaction, params};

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

struct Last {
    day: String,
    boot: String,
    counter: i64,
    read_ms: i64,
}

/// What a reading adds to its day.
struct Added {
    bytes: i64,
    since_ms: i64,
    partial: bool,
}

/// What a disk took today up to `now`, as [`add`] would count it, so a view agrees with the next
/// command's record. `last` is the disk's newest kept day.
pub fn so_far(last: Option<&DiskDay>, today: &Today, now: &DiskReading) -> DiskDay {
    let before = last.map(|day| Last {
        day: day.day.clone(),
        boot: day.boot.clone(),
        counter: day.counter,
        read_ms: day.read_ms,
    });
    let same_day = last.filter(|day| day.day == today.day);
    if let Some(day) = same_day.filter(|day| now.read_ms <= day.read_ms) {
        return day.clone();
    }
    let booted_today = now.booted_ms >= today.starts_ms;
    let added = added(now, before.as_ref(), &today.day, booted_today);
    DiskDay {
        age: 0,
        day: today.day.clone(),
        disk: now.disk.clone(),
        bytes: same_day
            .map_or(0, |day| day.bytes)
            .saturating_add(added.bytes.unsigned_abs()),
        since_ms: same_day.map_or(added.since_ms, |day| day.since_ms),
        partial: added.partial || same_day.is_some_and(|day| day.partial),
        boot: now.boot.clone(),
        counter: clamp(now.counter),
        read_ms: now.read_ms,
    }
}

pub(super) fn add(tx: &Transaction<'_>, reading: &DiskReading) -> rusqlite::Result<()> {
    let last = tx
        .prepare_cached(
            "SELECT day, boot, counter, read_ms FROM disk_day WHERE disk = ?1
             ORDER BY read_ms DESC LIMIT 1",
        )?
        .query_row([&reading.disk], |row| {
            Ok(Last {
                day: row.get(0)?,
                boot: row.get(1)?,
                counter: row.get(2)?,
                read_ms: row.get(3)?,
            })
        })
        .optional()?;
    // Two runs that end together can write their readings in the other order.
    if last.as_ref().is_some_and(|l| reading.read_ms <= l.read_ms) {
        return Ok(());
    }
    let today = day_of(tx, reading.read_ms)?;
    let booted_today = day_of(tx, reading.booted_ms)? == today;
    let added = added(reading, last.as_ref(), &today, booted_today);
    if let Some(l) = last.filter(|l| l.boot != reading.boot && l.day != today) {
        tx.execute(
            "UPDATE disk_day SET partial = 1 WHERE disk = ?1 AND day = ?2",
            params![reading.disk, l.day],
        )?;
    }
    tx.prepare_cached(
        "INSERT INTO disk_day (day, disk, bytes, since_ms, boot, counter, read_ms, partial)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (day, disk) DO UPDATE SET bytes = bytes + excluded.bytes,
           boot = excluded.boot, counter = excluded.counter, read_ms = excluded.read_ms,
           partial = max(partial, excluded.partial)",
    )?
    .execute(params![
        today,
        reading.disk,
        added.bytes,
        added.since_ms,
        reading.boot,
        clamp(reading.counter),
        reading.read_ms,
        added.partial,
    ])?;
    tx.prepare_cached("DELETE FROM disk_day WHERE day < date(?1, ?2)")?
        .execute(params![today, format!("-{KEEP_DAYS} days")])?;
    Ok(())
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
        // The counter went back within one boot: it wrapped, or the disk was attached again. What
        // it holds now was written since, so it is a floor.
        Some(l) if counter < l.counter => Added {
            bytes: counter,
            since_ms: l.read_ms,
            partial: true,
        },
        Some(l) => Added {
            bytes: counter - l.counter,
            since_ms: l.read_ms,
            partial: false,
        },
    }
}

/// The day on this computer's calendar, as `YYYY-MM-DD`.
pub(super) fn day_of(tx: &Transaction<'_>, at_ms: i64) -> rusqlite::Result<String> {
    tx.prepare_cached("SELECT date(?1 / 1000, 'unixepoch', 'localtime')")?
        .query_row([at_ms], |row| row.get(0))
}
