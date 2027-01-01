//! The summaries the analytics read: each command added, in the transaction that keeps it, to
//! its local hour's sums, its session's state, its starter's spreads, its day's commands and its
//! targets' days.
//!
//! Every command any build keeps is queued by a trigger, so this adds what is queued, oldest first,
//! and empties the queue. Older builds' commands wait there until a build that knows the summaries
//! keeps one; a reader folds the waiting ones the same way, in memory, and adds them to what it
//! reads. A store from before the summaries has neither queue nor summaries, so a reader folds
//! every kept command instead.

pub(crate) mod command;
pub(crate) mod days;
mod hour;
mod session;
pub mod spread;
pub(crate) mod targets;
pub(crate) mod written;

use crate::store::WRITTEN_SCHEMA;
use command::Queued;
pub(crate) use days::{DayCommand, DayKey};
pub(crate) use hour::{Hour, HourKey};
use rusqlite::{Connection, Transaction, params};
use session::{Run, Session};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
pub(crate) use targets::{TargetKey, TargetSum};
pub(crate) use written::{BuildKey, Known};

/// Which commands a fold takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// The queued ones, of a store at this schema, which keeps summaries.
    Queued(u32),
    /// Every kept one, of a store at this schema from before the summaries, which has no session
    /// state either.
    Every(u32),
}

impl Source {
    /// The `FROM` of its commands, as `c`.
    fn commands(self) -> &'static str {
        match self {
            // CROSS JOIN keeps the queue outside: SQLite would otherwise walk every kept command
            // in start order to save a sort of the few queued, and look each up in the queue.
            Self::Queued(_) => "command_unsummed u CROSS JOIN command_run c ON c.id = u.id",
            Self::Every(_) => "command_run c",
        }
    }

    /// `column` of `c`, or `NULL` where a store at the source's schema lacks it. An older build
    /// did not record it, so it reads as unknown.
    fn column(self, column: &'static str, since: u32) -> &'static str {
        match self {
            Self::Queued(written) | Self::Every(written) if written < since => "NULL",
            _ => column,
        }
    }
}

/// One session's day: the day, starter, narrowed or not, and session.
pub(crate) type SessionDay = (String, String, bool, String);

/// One spread's bucket: the day, starter, whether it is of the fold over full runs only, `gap` or
/// `green`, and the bucket.
pub(crate) type SpreadKey = (String, String, bool, &'static str, i64);

/// What the queued commands add, gathered before it is written so each row is written once.
#[derive(Default)]
pub(crate) struct Added {
    pub(crate) hours: BTreeMap<HourKey, Hour>,
    pub(crate) session_days: BTreeSet<SessionDay>,
    pub(crate) spreads: BTreeMap<SpreadKey, i64>,
    pub(crate) days: BTreeMap<DayKey, DayCommand>,
    /// Whole times of passed and failed commands, by day key and bucket.
    pub(crate) wholes: BTreeMap<(DayKey, i64), i64>,
    pub(crate) targets: BTreeMap<TargetKey, TargetSum>,
    /// The Cargo builds of those targets, by why they kept out of RAM.
    pub(crate) builds: BTreeMap<BuildKey, u64>,
    /// Times of full passes, by target key and bucket.
    pub(crate) fulls: BTreeMap<(TargetKey, i64), i64>,
    /// Each session's fold, by session and whether it takes full runs only.
    sessions: HashMap<(String, bool), Session>,
    /// Whether the store keeps session state to go on from.
    kept_sessions: bool,
}

/// The commands of `source` folded into what they add, oldest first, without writing it.
pub(crate) fn fold(conn: &Connection, source: Source) -> rusqlite::Result<Added> {
    let mut added = Added {
        kept_sessions: matches!(source, Source::Queued(_)),
        ..Added::default()
    };
    let mut statement = conn.prepare_cached(&command::sql(source))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        added.take(conn, Queued::of(row)?)?;
    }
    Ok(added)
}

/// [`fold`] with the targets of the same commands: what the day lists need, and Activity not.
pub(crate) fn fold_all(conn: &Connection, source: Source) -> rusqlite::Result<Added> {
    let mut added = fold(conn, source)?;
    targets::fold(conn, source, &mut added)?;
    Ok(added)
}

/// Adds every queued command to the summaries and empties the queue, in `tx` of a store whose last
/// step is `known`.
pub(crate) fn add_queued(tx: &Transaction<'_>, known: u32) -> rusqlite::Result<()> {
    let added = fold_all(tx, Source::Queued(known))?;
    added.write(tx)?;
    if known >= WRITTEN_SCHEMA {
        written::write(tx, &added)?;
    }
    tx.execute("DELETE FROM command_unsummed", [])?;
    Ok(())
}

impl Added {
    fn take(&mut self, conn: &Connection, q: Queued) -> rusqlite::Result<()> {
        let mut extra = q.extra();
        if let Some(key) = &q.session {
            let (day, starter, narrowed) = (&q.key.day, &q.key.starter, q.key.narrowed);
            self.session_days
                .insert((day.clone(), starter.clone(), narrowed, key.clone()));
            // A narrowed run moves only the fold over every run.
            for full_only in [false, true].into_iter().filter(|f| !(*f && narrowed)) {
                let after = self.follow(conn, (key, full_only), &q)?;
                match full_only {
                    true => extra.same_again_full = u64::from(after.same_again),
                    false => extra.same_again = u64::from(after.same_again),
                }
                let mut spread = |kind, bucket| {
                    *self
                        .spreads
                        .entry((day.clone(), starter.clone(), full_only, kind, bucket))
                        .or_default() += 1;
                };
                if let Some(ms) = after.gap_ms {
                    spread("gap", spread::bucket_of(ms));
                }
                if let Some(runs) = after.green {
                    spread("green", i64::from(runs));
                }
            }
        }
        self.days.entry(q.day_key()).or_default().add(&q.day);
        if let Some(ms) = q.whole_ms {
            *self
                .wholes
                .entry((q.day_key(), spread::bucket_of(ms)))
                .or_default() += 1;
        }
        let hour = self
            .hours
            .entry(q.key)
            .or_insert_with(|| Hour::new(q.started_ms));
        hour.add(&q.sums, &extra, q.started_ms);
        Ok(())
    }

    /// Moves session `key`'s fold over full runs only, or over every run, on to `q`.
    fn follow(
        &mut self,
        conn: &Connection,
        (key, full_only): (&str, bool),
        q: &Queued,
    ) -> rusqlite::Result<session::After> {
        let session = match self.sessions.entry((key.to_owned(), full_only)) {
            Entry::Occupied(found) => found.into_mut(),
            Entry::Vacant(new) => new.insert(match self.kept_sessions {
                true => Session::load(conn, (key, full_only))?,
                false => Session::default(),
            }),
        };
        Ok(session.follow(&Run {
            project: &q.key.project,
            exit: q.exit,
            started_ms: q.started_ms,
            day: &q.key.day,
            commit: q.commit.as_deref(),
            args: q.args.as_deref(),
        }))
    }

    fn write(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        for (key, hour) in &self.hours {
            hour::upsert(tx, key, hour)?;
        }
        for (day, starter, narrowed, session) in &self.session_days {
            tx.prepare_cached(
                "INSERT OR IGNORE INTO session_day (day, starter, narrowed, session)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![day, starter, narrowed, session])?;
        }
        for ((day, starter, full_only, kind, bucket), n) in &self.spreads {
            tx.prepare_cached(
                "INSERT INTO starter_spread (day, starter, full_only, kind, bucket, n)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (day, starter, full_only, kind, bucket) DO UPDATE SET n = n + excluded.n",
            )?
            .execute(params![day, starter, full_only, kind, bucket, n])?;
        }
        for ((key, full_only), session) in &self.sessions {
            session.save(tx, (key, *full_only))?;
        }
        days::write(tx, self)
    }
}
