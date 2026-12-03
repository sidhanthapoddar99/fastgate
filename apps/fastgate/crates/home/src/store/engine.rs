//! Best-effort persistence for the running image. Contention never waits for a memo.

use super::{MIGRATIONS, Reader, Store};
use crate::{Area, Home};
use rusqlite::{OptionalExtension, params};
use std::time::Duration;

const KEEP: i64 = 64;

/// Read a digest for the exact stamp, same boot and a non-regressing clock.
pub fn lookup(home: &Home, stamp: &[u8; 32], boot: &str, now: i64) -> Option<[u8; 32]> {
    let reader = Reader::open_wait(&home.path(Area::Store), MIGRATIONS, Duration::ZERO).ok()?;
    find(&reader, stamp, boot, now)
}

/// [`lookup`] for a caller that must change nothing under the home. It reads the store as
/// unchangeable, so it makes no SQLite side file, and a digest that a checkpoint has not yet copied
/// into the store's main file reads as absent. A checkpoint running meanwhile can make the read
/// fail or see a mix of pages, so a caller uses what it finds only where a wrong digest costs a
/// recomputation and never a wrong answer.
pub fn lookup_unchanged(home: &Home, stamp: &[u8; 32], boot: &str, now: i64) -> Option<[u8; 32]> {
    let reader = Reader::open_immutable(&home.path(Area::Store), MIGRATIONS).ok()?;
    find(&reader, stamp, boot, now)
}

fn find(reader: &Reader, stamp: &[u8; 32], boot: &str, now: i64) -> Option<[u8; 32]> {
    reader
        .connection()
        .query_row(
            "SELECT digest FROM engine_digest
             WHERE stamp = ?1 AND boot = ?2 AND recorded_ns <= ?3",
            params![stamp, boot, now],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
        .ok()??
        .try_into()
        .ok()
}

/// Store a digest whose executable identity the caller already verified.
pub fn remember(home: &Home, stamp: &[u8; 32], boot: &str, now: i64, digest: &[u8; 32]) {
    let Ok(mut store) = Store::open_at_wait(&home.path(Area::Store), MIGRATIONS, Duration::ZERO)
    else {
        return;
    };
    let _ = store.batch(|tx| {
        tx.execute(
            "INSERT OR REPLACE INTO engine_digest (stamp, boot, recorded_ns, digest)
             VALUES (?1, ?2, ?3, ?4)",
            params![stamp, boot, now, digest],
        )?;
        tx.execute(
            "DELETE FROM engine_digest WHERE rowid IN (
                SELECT rowid FROM engine_digest ORDER BY rowid DESC LIMIT -1 OFFSET ?1
             )",
            [KEEP],
        )?;
        Ok(())
    });
}
