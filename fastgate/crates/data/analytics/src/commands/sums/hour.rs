//! One local hour of one starter in one project: what its commands add up to.

use crate::commands::read::Sums;
use crate::timings::nanos;
use rusqlite::{Transaction, params};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct HourKey {
    /// The local day, as `YYYY-MM-DD`, and the hour in it, 0 to 23.
    pub(crate) day: String,
    pub(crate) hour: u8,
    pub(crate) starter: String,
    pub(crate) project: String,
    /// Its commands were given `--filter` or `--case`.
    pub(crate) narrowed: bool,
}

/// The counts the starters' ranges add up beside the sums.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extra {
    /// Commands whose arguments ask for everything, for no reuse, or were not recorded.
    pub(crate) everything: u64,
    pub(crate) no_cache: u64,
    pub(crate) args_unknown: u64,
    /// Commands an agent session ran, and those that repeated its pass before among every run,
    /// and among its full runs only (for a full run).
    pub(crate) in_session: u64,
    pub(crate) same_again: u64,
    pub(crate) same_again_full: u64,
}

pub(crate) struct Hour {
    pub(crate) sums: Sums,
    pub(crate) extra: Extra,
    /// When its oldest command started.
    pub(crate) oldest_ms: i64,
}

impl Hour {
    pub(super) fn new(started_ms: i64) -> Self {
        Self {
            sums: Sums::default(),
            extra: Extra::default(),
            oldest_ms: started_ms,
        }
    }

    pub(super) fn add(&mut self, sums: &Sums, extra: &Extra, started_ms: i64) {
        self.sums.add(sums);
        let e = &mut self.extra;
        e.everything += extra.everything;
        e.no_cache += extra.no_cache;
        e.args_unknown += extra.args_unknown;
        e.in_session += extra.in_session;
        e.same_again += extra.same_again;
        e.same_again_full += extra.same_again_full;
        self.oldest_ms = self.oldest_ms.min(started_ms);
    }
}

/// Adds `hour` to its row. A largest value is kept where it is known; SQLite's `max` of a known
/// and an unknown one is unknown, so the known one is taken then.
pub(super) fn upsert(tx: &Transaction<'_>, key: &HourKey, hour: &Hour) -> rusqlite::Result<()> {
    let (s, e) = (&hour.sums, &hour.extra);
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    tx.prepare_cached(
        "INSERT INTO hour_sum (day, hour, starter, project, runs, passed, failed, not_run,
           interrupted, whole_ns, waited_ns, built_ns, tested_ns, parts_unknown, tests,
           tests_unknown, reused, saved_ns, saved_unknown, cpu_ns, cpu_unknown, reserved_most,
           reserved_unknown, peak_most, peak_unknown, waited_memory, everything, no_cache,
           args_unknown, in_session, same_again, oldest_ms, narrowed, same_again_full)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
           ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34)
         ON CONFLICT (day, hour, starter, project, narrowed) DO UPDATE SET
           runs = runs + excluded.runs, passed = passed + excluded.passed,
           failed = failed + excluded.failed, not_run = not_run + excluded.not_run,
           interrupted = interrupted + excluded.interrupted,
           whole_ns = whole_ns + excluded.whole_ns, waited_ns = waited_ns + excluded.waited_ns,
           built_ns = built_ns + excluded.built_ns, tested_ns = tested_ns + excluded.tested_ns,
           parts_unknown = parts_unknown + excluded.parts_unknown,
           tests = tests + excluded.tests, tests_unknown = tests_unknown + excluded.tests_unknown,
           reused = reused + excluded.reused, saved_ns = saved_ns + excluded.saved_ns,
           saved_unknown = saved_unknown + excluded.saved_unknown,
           cpu_ns = cpu_ns + excluded.cpu_ns, cpu_unknown = cpu_unknown + excluded.cpu_unknown,
           reserved_most = coalesce(max(reserved_most, excluded.reserved_most), reserved_most,
             excluded.reserved_most),
           reserved_unknown = reserved_unknown + excluded.reserved_unknown,
           peak_most = coalesce(max(peak_most, excluded.peak_most), peak_most, excluded.peak_most),
           peak_unknown = peak_unknown + excluded.peak_unknown,
           waited_memory = waited_memory + excluded.waited_memory,
           everything = everything + excluded.everything,
           no_cache = no_cache + excluded.no_cache,
           args_unknown = args_unknown + excluded.args_unknown,
           in_session = in_session + excluded.in_session,
           same_again = same_again + excluded.same_again,
           same_again_full = same_again_full + excluded.same_again_full,
           oldest_ms = min(oldest_ms, excluded.oldest_ms)",
    )?
    .execute(params![
        key.day,
        key.hour,
        key.starter,
        key.project,
        int(s.runs),
        int(s.passed),
        int(s.failed),
        int(s.not_run),
        int(s.interrupted),
        nanos(s.whole),
        nanos(s.waited),
        nanos(s.built),
        nanos(s.tested),
        int(s.parts_unknown),
        int(s.tests),
        int(s.tests_unknown),
        int(s.reused),
        nanos(s.saved),
        int(s.saved_unknown),
        nanos(s.cpu),
        int(s.cpu_unknown),
        s.reserved_most.map(int),
        int(s.reserved_unknown),
        s.peak_most.map(int),
        int(s.peak_unknown),
        int(s.waited_memory),
        int(e.everything),
        int(e.no_cache),
        int(e.args_unknown),
        int(e.in_session),
        int(e.same_again),
        hour.oldest_ms,
        key.narrowed,
        int(e.same_again_full),
    ])?;
    Ok(())
}
