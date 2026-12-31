//! Cases from one run of one target, for insights and scheduling.

use super::names::{self, Name, Places};
use super::pack::{Attempt, unpack};
use super::read::damaged;
use crate::Reader;
use crate::store::{CASE_KEYS_SCHEMA, CASE_SETS_SCHEMA};
use crate::timings::read::{nanos, query, read_error};
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::time::Duration;

/// One passed first attempt: the case's key, its shown name and its time.
pub(in crate::timings) type Passed = (String, String, Duration);

/// The names of one target's cases, kept from one of its runs to the next.
#[derive(Default)]
pub(in crate::timings) struct Known(Option<(i64, Vec<Name>)>);

impl Known {
    fn of(&mut self, reader: &Reader, group: i64) -> fastgate_diag::Result<&[Name]> {
        if self.0.as_ref().is_none_or(|(known, _)| *known != group) {
            let names = names::of_group(reader.connection(), group).map_err(read_error)?;
            self.0 = Some((group, names));
        }
        Ok(self.0.as_ref().map_or(&[], |(_, names)| names))
    }
}

/// The passed first attempts of `target` in `run`, or `None` when they are more than `most`.
pub(in crate::timings) fn passed_first_attempts(
    reader: &Reader,
    (run, target): (&str, &str),
    known: &mut Known,
    most: usize,
) -> fastgate_diag::Result<Option<Vec<Passed>>> {
    let Some((group, packed)) = packed(reader, run, target)? else {
        return older(reader, run, target, most);
    };
    let attempts = unpack(&packed).ok_or_else(|| damaged(run, target))?;
    let passed = |a: &&Attempt<'_>| a.attempt == 1 && a.status == crate::outcome::PASSED;
    if attempts.iter().filter(passed).count() > most {
        return Ok(None);
    }
    let names = known.of(reader, group)?;
    let mut places = Places::new(names);
    let mut out = Vec::new();
    for attempt in attempts.iter().filter(passed) {
        let at = places.of(attempt.number);
        let name = &names[at.ok_or_else(|| damaged(run, target))?];
        if let Some(time) = attempt.duration().filter(|_| !name.whole) {
            out.push((name.key.clone(), name.id.clone(), time));
        }
    }
    Ok(Some(out))
}

/// The times of all cases of one run of a target, added up, and zero for one that kept none. When it
/// `has_parts`, also by part. When asked, keep the case IDs of this run in the same pass.
pub(in crate::timings) fn added_up(
    reader: &Reader,
    (run, target): (&str, &str),
    has_parts: bool,
    mut ids: Option<&mut Vec<String>>,
) -> fastgate_diag::Result<(Duration, BTreeMap<String, Duration>)> {
    let Some((group, packed)) = packed(reader, run, target)? else {
        return Ok(Default::default());
    };
    let attempts = unpack(&packed).ok_or_else(|| damaged(run, target))?;
    let mut known = Known::default();
    let read_names = has_parts || ids.is_some();
    let names = if read_names {
        known.of(reader, group)?
    } else {
        &[]
    };
    let mut places = Places::new(names);
    let (mut all, mut parts) = (Duration::ZERO, BTreeMap::<String, Duration>::new());
    for attempt in &attempts {
        let time = attempt.duration().unwrap_or_default();
        all = all.saturating_add(time);
        if !read_names {
            continue;
        }
        let at = places
            .of(attempt.number)
            .ok_or_else(|| damaged(run, target))?;
        let name = &names[at];
        if let Some(ids) = &mut ids
            && attempt.attempt == 1
            && !name.whole
        {
            ids.push(name.id.clone());
        }
        if has_parts && let Some((part, _)) = name.id.split_once("::") {
            let sum = parts.entry(part.to_owned()).or_default();
            *sum = sum.saturating_add(time);
        }
    }
    Ok((all, parts))
}

fn packed(
    reader: &Reader,
    run: &str,
    target: &str,
) -> fastgate_diag::Result<Option<(i64, Vec<u8>)>> {
    if reader.schema().written < CASE_SETS_SCHEMA {
        return Ok(None);
    }
    let read = || {
        reader
            .connection()
            .prepare_cached(
                "SELECT group_id, packed FROM case_set WHERE run_id = ?1 AND target = ?2",
            )?
            .query_row([run, target], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
    };
    read().map_err(read_error)
}

/// The same from the rows an older build wrote.
fn older(
    reader: &Reader,
    run: &str,
    target: &str,
    most: usize,
) -> fastgate_diag::Result<Option<Vec<Passed>>> {
    let from = |table: &str, key: &str| {
        format!(
            "SELECT {key} AS key, case_id, duration_ns FROM {table}
             WHERE run_id = ?1 AND target = ?2 AND whole = 0 AND attempt = 1
             AND status = 'passed' AND duration_ns >= 0"
        )
    };
    let mut source = from("case_run", "case_id");
    if reader.schema().written >= CASE_KEYS_SCHEMA {
        source = format!("{} UNION ALL {source}", from("keyed_case_run", "case_key"));
    }
    let rows = query(
        reader,
        &format!("{source} LIMIT ?3"),
        &[run, target, &most.saturating_add(1).to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, nanos(row.get(2)?))),
    )?;
    Ok((rows.len() <= most).then_some(rows))
}
