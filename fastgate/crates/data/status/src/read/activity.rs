//! The kept commands added up, as the document shows them.

use crate::doc::{Activity, Bucket, Shared, StarterSums};
use fastgate_analytics::Reader;
use fastgate_analytics::commands as kept;
use fastgate_base::time::millis;

/// One read of the store, with the day its ages count from. `None` for a store that holds no
/// commands yet.
pub(crate) struct Read {
    pub activity: Shared<Activity>,
    pub today: kept::Today,
}

pub(crate) fn read(
    reader: &Reader,
    now_ms: u64,
    keep_days: u32,
) -> fastgate_diag::Result<Option<Read>> {
    let at_ms = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let Some(read) = kept::activity(reader, at_ms, keep_days)? else {
        return Ok(None);
    };
    Ok(Some(Read {
        activity: Shared::from(Activity {
            read_at_ms: now_ms,
            oldest_ms: read.oldest_ms,
            keep_days,
            hours: read.hours.iter().map(bucket).collect(),
            days: read.days.iter().map(bucket).collect(),
            starters: read.starters.iter().map(starter).collect(),
            left_out: read.left_out,
        }),
        today: read.today,
    }))
}

fn bucket(b: &kept::Bucket) -> Bucket {
    let s = &b.sums;
    Bucket {
        age: b.age,
        day: b.day.clone(),
        hour: b.hour,
        starter: b.starter.clone(),
        project: b.project.clone(),
        narrowed: b.narrowed,
        runs: s.runs,
        passed: s.passed,
        failed: s.failed,
        not_run: s.not_run,
        interrupted: s.interrupted,
        whole_ms: millis(s.whole),
        waited_ms: millis(s.waited),
        built_ms: millis(s.built),
        tested_ms: millis(s.tested),
        parts_unknown: s.parts_unknown,
        tests: s.tests,
        tests_unknown: s.tests_unknown,
        reused: s.reused,
        saved_ms: millis(s.saved),
        saved_unknown: s.saved_unknown,
        cpu_ms: millis(s.cpu),
        cpu_unknown: s.cpu_unknown,
        reserved_most: s.reserved_most,
        reserved_unknown: s.reserved_unknown,
        peak_most: s.peak_most,
        peak_unknown: s.peak_unknown,
        waited_memory: s.waited_memory,
    }
}

fn starter(s: &kept::StarterSums) -> StarterSums {
    StarterSums {
        days: s.days,
        starter: s.starter.clone(),
        narrowed: s.narrowed,
        runs: s.runs,
        failed: s.failed,
        sessions: s.sessions,
        runs_in_sessions: s.runs_in_sessions,
        gap_ms: s.gap.map(millis),
        to_green: s.to_green,
        everything: s.everything,
        no_cache: s.no_cache,
        args_unknown: s.args_unknown,
        same_again: s.same_again,
    }
}
