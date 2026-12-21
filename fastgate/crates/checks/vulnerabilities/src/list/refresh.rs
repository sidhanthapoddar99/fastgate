//! Brings the lists up to date. One process does it at a time, and only this module writes a list.

use super::archive::{self, Malware, Records};
use super::changes::{self, Changes};
use super::fetch::Source;
use super::record::{Advisory, Raw};
use super::table::{ListState, Table};
use crate::language::Language;
use fastgate_base::fs::flock::{FileLock, open_lock_file_nonblocking};
use fastgate_base::time::now_ms;
use fastgate_store::{Area, Home};
use std::fs::TryLockError;
use std::io::{BufRead, Read};
use std::time::{Duration, Instant};

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// A whole list again this often, because the index of changes does not name a record that its
/// source took away.
const WHOLE_MS: u64 = 30 * DAY_MS;

/// The bytes of a zip's end that say where its directory is.
const END: u32 = 1 << 10;

/// The longest a refresh by itself may take, and the most memory it may map. Only Linux counts what
/// a program maps in a way that says something about its memory.
const LONGEST: Duration = Duration::from_secs(30 * 60);
#[cfg(target_os = "linux")]
const MOST_MEMORY: u64 = 2 << 30;

/// How often the lists are read again, in days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Every(pub u32);

impl Default for Every {
    fn default() -> Self {
        Self(1)
    }
}

/// When a refresh reads a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// At once, after another refresh that runs now.
    Now,
    /// Only a list that is due, and only when no other refresh runs.
    Due(Every),
}

/// What a refresh did with one language's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    pub language: Language,
    /// The count of records read, or why the list stays as it was.
    pub outcome: Result<usize, String>,
}

impl Every {
    /// Whether a list in this state is to be read again. After a failed try, only an hour later.
    /// A clock that went back makes it due.
    pub fn due(self, state: Option<&ListState>, now: u64) -> bool {
        let since =
            |then: Option<u64>, ms: u64| then.is_none_or(|then| now < then || now - then >= ms);
        self.0 > 0
            && state.is_none_or(|state| {
                since(state.refreshed_ms, u64::from(self.0) * DAY_MS)
                    && since(state.tried_ms, HOUR_MS)
            })
    }

    /// Whether a list is too old to say that nothing is known: after 7 days, or after two refreshes
    /// were missed when that is longer.
    pub fn too_old(self, refreshed_ms: u64, now: u64) -> bool {
        now.saturating_sub(refreshed_ms) > u64::from(self.0.saturating_mul(2).max(7)) * DAY_MS
    }
}

/// Reads the lists of `languages` again, and of every language that a project here used. Then it
/// matches every kept lockfile whose list changed.
pub fn refresh(
    home: &Home,
    source: &Source,
    languages: &[Language],
    malware: bool,
    when: When,
) -> Result<Vec<Refreshed>, String> {
    let asked = now_ms();
    let Some(_only) = only_one(home, when)? else {
        return Ok(Vec::new());
    };
    let mut table = Table::open(home)?;
    table.want(languages)?;
    let mut due_now = Vec::new();
    for language in table.languages()? {
        let state = table.state(language)?.unwrap_or_default();
        let read = match when {
            // Another refresh may have read it while this one waited for its turn.
            When::Now => {
                state.refreshed_ms.is_none_or(|at| at < asked)
                    || state.malware != takes_malware(language, malware)
            }
            When::Due(every) => due(every, language, Some(&state), malware),
        };
        if read {
            due_now.push((language, state));
        }
    }
    // Noted before the first byte: one that is killed must not start again after every run.
    let languages: Vec<Language> = due_now.iter().map(|(language, _)| *language).collect();
    table.began(&languages, now_ms())?;
    let mut done = Vec::new();
    for (language, state) in due_now {
        let outcome = one(&mut table, source, language, &state, malware);
        if let Err(why) = &outcome {
            table.failed(language, now_ms(), why)?;
        }
        done.push(Refreshed { language, outcome });
    }
    let mut again = Vec::new();
    for (key, language, generation, lock) in table.behind(now_ms())? {
        again.push((
            key,
            generation,
            crate::check::matches(&table, language, &lock)?,
        ));
    }
    table.matched(&again)?;
    Ok(done)
}

/// Whether a refresh by itself reads the list of `language` now: it is old, or it was read with
/// another setting for malware.
pub fn due(every: Every, language: Language, state: Option<&ListState>, malware: bool) -> bool {
    let now = now_ms();
    let other = |state: &ListState| {
        state.refreshed_ms.is_some() && state.malware != takes_malware(language, malware)
    };
    // A list read with the other setting is due whatever its age. Only a try without success waits.
    let asked = state.filter(|state| other(state)).map(|state| ListState {
        refreshed_ms: None,
        tried_ms: state
            .tried_ms
            .filter(|_| state.tried_ms > state.refreshed_ms),
        ..state.clone()
    });
    every.due(asked.as_ref().or(state), now)
}

/// Only npm's malware is so much that it is left out.
fn takes_malware(language: Language, malware: bool) -> bool {
    malware || language != Language::Npm
}

/// The turn of a refresh or of a clear, which waits for the one that has it.
pub(super) fn turn(home: &Home) -> Result<Option<FileLock>, String> {
    only_one(home, When::Now)
}

/// The turn of this process, or `None` when another refresh has it and this one need not wait.
fn only_one(home: &Home, when: When) -> Result<Option<FileLock>, String> {
    let path = home.path(Area::Vulnerabilities).join("refresh.lock");
    let failed = |e: std::io::Error| format!("{} could not be locked: {e}", path.display());
    let file = open_lock_file_nonblocking(&path).map_err(failed)?;
    match when {
        When::Now => {
            let end = Instant::now() + LONGEST;
            FileLock::exclusive_until(file, end, || Ok(()), failed).map(Some)
        }
        When::Due(_) => match FileLock::try_exclusive(file) {
            Ok(lock) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(failed(e)),
        },
    }
}

/// Reads one list: its changes, or the whole of it.
fn one(
    table: &mut Table,
    source: &Source,
    language: Language,
    state: &ListState,
    malware: bool,
) -> Result<usize, String> {
    let malware = takes_malware(language, malware);
    let now = now_ms();
    let fresh = (state.full_ms).is_some_and(|full| now >= full && now - full < WHOLE_MS);
    if fresh
        && state.malware == malware
        && let Some(changed) = changed(table, source, language, malware)?
    {
        table.change(language, now, &changed, false)?;
        return Ok(changed.len());
    }
    let known = state.etag.as_deref().filter(|_| state.malware == malware);
    let Some((list, etag)) = whole(source, language, malware, known)? else {
        table.change(language, now, &[], true)?;
        return Ok(0);
    };
    table.replace(language, now, &list, etag.as_deref(), malware)?;
    Ok(list.advisories.len())
}

/// The records that changed. `None` when only the whole list helps.
fn changed(
    table: &Table,
    source: &Source,
    language: Language,
    malware: bool,
) -> Result<Option<Vec<Advisory>>, String> {
    let mut index = source.open(&format!("{}/modified_id.csv", language.osv()), None, None)?;
    if index.status != 200 {
        return Ok(None);
    }
    let Changes::Few(ids) = changes::read(&mut index.body, &table.known(language)?, malware)?
    else {
        return Ok(None);
    };
    // An index that was read to its end must be whole.
    if index.body.fill_buf().map_or(true, <[u8]>::is_empty) {
        index.body.finish()?;
    }
    if ids.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let files = ids.iter().map(|id| format!("{}/{id}.json", language.osv()));
    let mut body = source.open_each(files)?;
    let records = serde_json::Deserializer::from_reader(&mut body).into_iter::<Raw>();
    let read: Vec<Advisory> = (records.map_while(Result::ok))
        .map(|raw| Advisory::from_raw(language, raw))
        .collect();
    // One that is missing or cannot be read says too little to go on without the whole list.
    Ok((read.len() == ids.len()).then_some(read))
}

/// The whole list with its ETag. `None` when it is the one already `known`.
fn whole(
    source: &Source,
    language: Language,
    malware: bool,
    known: Option<&str>,
) -> Result<Option<(Records, Option<String>)>, String> {
    let file = format!("{}/all.zip", language.osv());
    let order = match malware {
        true => Order::Unknown,
        false => order(source, &file, known)?,
    };
    if order == Order::Same {
        return Ok(None);
    }
    let mut answer = source.open(&file, known, None)?;
    match answer.status {
        200 => {}
        304 => return Ok(None),
        status => return Err(format!("{}: the server answered {status}", source.name())),
    }
    let take = match order {
        _ if malware => Malware::Take,
        // What was said of another zip says nothing about this one.
        Order::MalwareLast(etag) if answer.etag.as_ref() == Some(&etag) => Malware::LeaveAndStop,
        _ => Malware::Leave,
    };
    let list = archive::read(language, &mut answer, take)?;
    Ok(Some((list, answer.etag)))
}

/// What a zip's own directory says before the zip is read.
#[derive(Debug, PartialEq, Eq)]
enum Order {
    /// It is the zip that was read last.
    Same,
    /// In the zip with this ETag every malware record comes after every other one. In npm's list
    /// they are nine tenths of the bytes, so a read that stops there saves the most.
    MalwareLast(String),
    Unknown,
}

fn order(source: &Source, file: &str, known: Option<&str>) -> Result<Order, String> {
    let mut answer = source.open(file, known, Some(&format!("-{END}")))?;
    if answer.status == 304 {
        return Ok(Order::Same);
    }
    // A server that does not know ranges sends the whole file, which this must not read.
    let (206, Some(etag)) = (answer.status, answer.etag.take()) else {
        return Ok(Order::Unknown);
    };
    let mut end = Vec::new();
    let read = answer.body.by_ref().take(u64::from(END) * 2);
    { read }
        .read_to_end(&mut end)
        .map_err(|e| format!("{}: {e}", source.name()))?;
    answer.body.finish()?;
    let Some((start, size)) = archive::directory(&end) else {
        return Ok(Order::Unknown);
    };
    let last = u64::from(start) + u64::from(size) - 1;
    let mut directory = source.open(file, None, Some(&format!("{start}-{last}")))?;
    if directory.status != 206 || directory.etag.as_ref() != Some(&etag) {
        return Ok(Order::Unknown);
    }
    let last = archive::malware_comes_last(&mut directory.body, size);
    let last = last.map_err(|e| format!("{}: {e}", source.name()))?;
    directory.body.finish()?;
    match last {
        true => Ok(Order::MalwareLast(etag)),
        false => Ok(Order::Unknown),
    }
}

/// Makes this process one that nobody waits for: a session of its own, so a signal to the run that
/// started it does not reach it, the lowest priority, and an end to its time and its memory.
pub fn confine() {
    #[cfg(unix)]
    {
        use rustix::process::{nice, setsid};
        let _ = setsid();
        let _ = nice(19);
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        let most = Some(MOST_MEMORY);
        let limit = Rlimit {
            current: most,
            maximum: most,
        };
        let _ = setrlimit(Resource::As, limit);
    }
    std::thread::spawn(|| {
        std::thread::sleep(LONGEST);
        // A list half written is not there: the table drops a write that never ended.
        std::process::exit(3);
    });
}

#[cfg(test)]
mod tests;
