//! One reverse scan of `hour_sum` along its primary key: builds the bounded hour and day buckets
//! and feeds the starters' range counts at the same time, with no SQLite sort or group step.

use super::{Bucket, Lists, StarterCounts, Sums};
use crate::commands::read::activity::{HOUR_DAYS, Summed};
use crate::commands::read::{Ages, duration, unsigned};
use crate::commands::sums::{Hour, HourKey};
use rusqlite::{Connection, Row, params};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Walks `hour_sum` backwards along its primary key (`day`, `hour`, `starter`, `project`,
/// `narrowed`), newest day first, with no temp B-tree.
const SQL: &str = "SELECT day, hour, starter, project, narrowed,
     runs, failed, everything, no_cache, args_unknown, in_session, same_again, same_again_full,
     oldest_ms,
     passed, not_run, interrupted, whole_ns, waited_ns, built_ns, tested_ns, parts_unknown,
     tests, tests_unknown, reused, saved_ns, saved_unknown, cpu_ns, cpu_unknown,
     reserved_most, reserved_unknown, peak_most, peak_unknown, waited_memory
   FROM hour_sum
   WHERE day <= ?1
   ORDER BY day DESC, hour DESC, starter DESC, project DESC, narrowed DESC";

/// Day buckets grouped by starter, project and narrowed without allocating keys for repeat rows.
type DaySums = BTreeMap<String, BTreeMap<String, [Option<Sums>; 2]>>;
/// Distinct `(starter, project, narrowed)` keys of a day past `most`, for `left_out`.
type DayKeys = BTreeMap<String, BTreeMap<String, [bool; 2]>>;
/// Queued hour rows grouped by day age.
type QueuedByAge<'a> = BTreeMap<u32, Vec<(&'a HourKey, &'a Hour)>>;

struct DayState {
    age: u32,
    day: String,
    mode: DayMode,
}

enum DayMode {
    /// Recent day with no queued rows: rows of each hour arrive in reverse bucket order.
    RecentFast {
        hour: Option<u8>,
        at_hour: Vec<Bucket>,
    },
    /// Recent day with queued rows to merge into the same hour buckets.
    RecentMerged(BTreeMap<(Reverse<u8>, String, String, bool), Sums>),
    /// Older day while `days` still has room.
    OlderCollect(DaySums),
    /// Older day after `days` is full: skips reading the bucket sums and counts only dropped keys.
    OlderDrop(DayKeys),
}

pub(super) fn read(
    conn: &Connection,
    ages: &mut Ages,
    (stored, queued): Summed<'_>,
    (most, kept): (usize, u32),
) -> rusqlite::Result<(Lists, StarterCounts)> {
    let mut lists = Lists::default();
    let mut counts = StarterCounts::default();
    let mut queued_by_age = collect_queued(conn, ages, queued, kept, &mut lists, &mut counts)?;
    if stored {
        let today = ages.today().to_owned();
        scan_stored(
            conn,
            ages,
            &today,
            (most, kept),
            &mut queued_by_age,
            &mut lists,
            &mut counts,
        )?;
    }
    for (age, entries) in queued_by_age {
        flush_queued_day(age, &entries, &mut lists, most);
    }
    lists.finish();
    Ok((lists, counts))
}

fn collect_queued<'a>(
    conn: &Connection,
    ages: &mut Ages,
    queued: &'a crate::commands::sums::Added,
    kept: u32,
    lists: &mut Lists,
    counts: &mut StarterCounts,
) -> rusqlite::Result<QueuedByAge<'a>> {
    let mut by_age: QueuedByAge<'a> = BTreeMap::new();
    for (key, hour) in &queued.hours {
        let Some(age) = ages.of(conn, &key.day)? else {
            continue;
        };
        lists.note_oldest(hour.oldest_ms);
        let (s, e) = (&hour.sums, &hour.extra);
        let numbers = [
            s.runs,
            s.failed,
            e.in_session,
            e.everything,
            e.no_cache,
            e.args_unknown,
        ];
        counts.add(
            age,
            kept,
            (&key.starter, key.narrowed),
            numbers,
            [e.same_again_full, e.same_again],
        );
        by_age.entry(age).or_default().push((key, hour));
    }
    Ok(by_age)
}

fn scan_stored(
    conn: &Connection,
    ages: &mut Ages,
    today: &str,
    (most, kept): (usize, u32),
    queued_by_age: &mut QueuedByAge<'_>,
    lists: &mut Lists,
    counts: &mut StarterCounts,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(SQL)?;
    let mut rows = statement.query(params![today])?;
    let mut current: Option<DayState> = None;
    while let Some(row) = rows.next()? {
        let day = row.get_ref(0)?.as_str()?;
        let same_day = current.as_ref().is_some_and(|s| s.day == day);
        if !same_day {
            if let Some(prev) = current.take() {
                let queued = queued_by_age.remove(&prev.age);
                flush_day(prev, queued, lists, most);
            }
            let Some(age) = ages.of(conn, day)? else {
                continue;
            };
            while queued_by_age
                .first_key_value()
                .is_some_and(|(&q_age, _)| q_age < age)
            {
                if let Some((q_age, entries)) = queued_by_age.pop_first() {
                    flush_queued_day(q_age, &entries, lists, most);
                }
            }
            current = Some(DayState::new(
                age,
                day.to_owned(),
                queued_by_age.contains_key(&age),
                lists.days.len() < most,
            ));
        }
        if let Some(state) = current.as_mut() {
            take_row(row, state, kept, lists, counts, most)?;
        }
    }
    if let Some(prev) = current {
        let queued = queued_by_age.remove(&prev.age);
        flush_day(prev, queued, lists, most);
    }
    Ok(())
}

impl DayState {
    fn new(age: u32, day: String, has_queued: bool, days_open: bool) -> Self {
        let mode = if age < HOUR_DAYS {
            if has_queued {
                DayMode::RecentMerged(BTreeMap::new())
            } else {
                DayMode::RecentFast {
                    hour: None,
                    at_hour: Vec::new(),
                }
            }
        } else if days_open {
            DayMode::OlderCollect(BTreeMap::new())
        } else {
            DayMode::OlderDrop(BTreeMap::new())
        };
        Self { age, day, mode }
    }
}

fn take_row(
    row: &Row<'_>,
    state: &mut DayState,
    kept: u32,
    lists: &mut Lists,
    counts: &mut StarterCounts,
    most: usize,
) -> rusqlite::Result<()> {
    let starter = row.get_ref(2)?.as_str()?;
    let project = row.get_ref(3)?.as_str()?;
    let narrowed: bool = row.get(4)?;
    let runs = unsigned(row.get(5)?);
    let failed = unsigned(row.get(6)?);
    let numbers = [
        runs,
        failed,
        unsigned(row.get(10)?),
        unsigned(row.get(7)?),
        unsigned(row.get(8)?),
        unsigned(row.get(9)?),
    ];
    let again = [unsigned(row.get(12)?), unsigned(row.get(11)?)];
    counts.add(state.age, kept, (starter, narrowed), numbers, again);
    lists.note_oldest(row.get(13)?);
    match &mut state.mode {
        DayMode::RecentFast { hour, at_hour } => {
            let h: u8 = row.get(1)?;
            if *hour != Some(h) {
                for b in at_hour.drain(..).rev() {
                    lists.take_hour(b, most);
                }
                *hour = Some(h);
            }
            at_hour.push(Bucket {
                age: state.age,
                day: state.day.clone(),
                hour: Some(h),
                starter: starter.to_owned(),
                project: project.to_owned(),
                narrowed,
                sums: read_sums(row, runs, failed)?,
            });
        }
        DayMode::RecentMerged(map) => {
            let h: u8 = row.get(1)?;
            let key = (Reverse(h), starter.to_owned(), project.to_owned(), narrowed);
            map.entry(key)
                .or_default()
                .add(&read_sums(row, runs, failed)?);
        }
        DayMode::OlderCollect(by_starter) => {
            let sums = read_sums(row, runs, failed)?;
            add_day_sum(by_starter, starter, project, narrowed, &sums);
        }
        DayMode::OlderDrop(by_starter) => {
            mark_day_key(by_starter, starter, project, narrowed);
        }
    }
    Ok(())
}

fn add_day_sum(
    by_starter: &mut DaySums,
    starter: &str,
    project: &str,
    narrowed: bool,
    sums: &Sums,
) {
    let projects = match by_starter.get_mut(starter) {
        Some(p) => p,
        None => by_starter.entry(starter.to_owned()).or_default(),
    };
    let slots = match projects.get_mut(project) {
        Some(s) => s,
        None => projects.entry(project.to_owned()).or_default(),
    };
    let slot = &mut slots[usize::from(narrowed)];
    match slot {
        Some(kept) => kept.add(sums),
        None => *slot = Some(sums.clone()),
    }
}

fn mark_day_key(by_starter: &mut DayKeys, starter: &str, project: &str, narrowed: bool) {
    let projects = match by_starter.get_mut(starter) {
        Some(p) => p,
        None => by_starter.entry(starter.to_owned()).or_default(),
    };
    let slots = match projects.get_mut(project) {
        Some(s) => s,
        None => projects.entry(project.to_owned()).or_default(),
    };
    slots[usize::from(narrowed)] = true;
}

fn flush_day(
    state: DayState,
    queued: Option<Vec<(&HourKey, &Hour)>>,
    lists: &mut Lists,
    most: usize,
) {
    let queued = queued.unwrap_or_default();
    match state.mode {
        DayMode::RecentFast { mut at_hour, .. } => {
            for b in at_hour.drain(..).rev() {
                lists.take_hour(b, most);
            }
        }
        DayMode::RecentMerged(mut map) => {
            for (k, h) in queued {
                let key = (
                    Reverse(k.hour),
                    k.starter.clone(),
                    k.project.clone(),
                    k.narrowed,
                );
                map.entry(key).or_default().add(&h.sums);
            }
            emit_recent(state.age, &state.day, map, lists, most);
        }
        DayMode::OlderCollect(mut by_starter) => {
            for (k, h) in queued {
                add_day_sum(&mut by_starter, &k.starter, &k.project, k.narrowed, &h.sums);
            }
            emit_older(state.age, &state.day, by_starter, lists, most);
        }
        DayMode::OlderDrop(mut by_starter) => {
            for (k, _) in queued {
                mark_day_key(&mut by_starter, &k.starter, &k.project, k.narrowed);
            }
            lists.left_out += count_keys(&by_starter);
        }
    }
}

fn flush_queued_day(age: u32, entries: &[(&HourKey, &Hour)], lists: &mut Lists, most: usize) {
    let Some((first, _)) = entries.first() else {
        return;
    };
    let day = &first.day;
    if age < HOUR_DAYS {
        let mut map: BTreeMap<(Reverse<u8>, String, String, bool), Sums> = BTreeMap::new();
        for (k, h) in entries {
            let key = (
                Reverse(k.hour),
                k.starter.clone(),
                k.project.clone(),
                k.narrowed,
            );
            map.entry(key).or_default().add(&h.sums);
        }
        emit_recent(age, day, map, lists, most);
    } else if lists.days.len() < most {
        let mut by_starter = DaySums::new();
        for (k, h) in entries {
            add_day_sum(&mut by_starter, &k.starter, &k.project, k.narrowed, &h.sums);
        }
        emit_older(age, day, by_starter, lists, most);
    } else {
        let mut by_starter = DayKeys::new();
        for (k, _) in entries {
            mark_day_key(&mut by_starter, &k.starter, &k.project, k.narrowed);
        }
        lists.left_out += count_keys(&by_starter);
    }
}

fn emit_recent(
    age: u32,
    day: &str,
    map: BTreeMap<(Reverse<u8>, String, String, bool), Sums>,
    lists: &mut Lists,
    most: usize,
) {
    for ((Reverse(hour), starter, project, narrowed), sums) in map {
        lists.take_hour(
            Bucket {
                age,
                day: day.to_owned(),
                hour: Some(hour),
                starter,
                project,
                narrowed,
                sums,
            },
            most,
        );
    }
}

fn emit_older(age: u32, day: &str, by_starter: DaySums, lists: &mut Lists, most: usize) {
    for (starter, projects) in by_starter {
        for (project, [full, narrowed]) in projects {
            for (flag, sums) in [(false, full), (true, narrowed)] {
                if let Some(sums) = sums {
                    lists.keep_day(
                        Bucket {
                            age,
                            day: day.to_owned(),
                            hour: None,
                            starter: starter.clone(),
                            project: project.clone(),
                            narrowed: flag,
                            sums,
                        },
                        most,
                    );
                }
            }
        }
    }
}

fn count_keys(by_starter: &DayKeys) -> u64 {
    let mut n = 0_u64;
    for projects in by_starter.values() {
        for &[a, b] in projects.values() {
            n += u64::from(a) + u64::from(b);
        }
    }
    n
}

fn read_sums(row: &Row<'_>, runs: u64, failed: u64) -> rusqlite::Result<Sums> {
    let count = |col: usize| row.get::<_, i64>(col).map(unsigned);
    let time = |col: usize| duration(row, col).map(Option::unwrap_or_default);
    let most = |col: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(col)?.map(unsigned));
    Ok(Sums {
        runs,
        passed: count(14)?,
        failed,
        not_run: count(15)?,
        interrupted: count(16)?,
        whole: time(17)?,
        waited: time(18)?,
        built: time(19)?,
        tested: time(20)?,
        parts_unknown: count(21)?,
        tests: count(22)?,
        tests_unknown: count(23)?,
        reused: count(24)?,
        saved: time(25)?,
        saved_unknown: count(26)?,
        cpu: time(27)?,
        cpu_unknown: count(28)?,
        reserved_most: most(29)?,
        reserved_unknown: count(30)?,
        peak_most: most(31)?,
        peak_unknown: count(32)?,
        waited_memory: count(33)?,
    })
}
