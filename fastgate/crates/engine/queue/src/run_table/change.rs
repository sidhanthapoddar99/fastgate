//! One change of the table: read, decide and write, with the tokens of the running build.

use super::store::Locked;
use super::{Pipe, REFUSED, Turns};
use fastgate_base::time::boot_ms;
use fastgate_schedule::run_table::{Answer, Table};

/// What one change of the table brought.
pub(super) struct Changed {
    pub(super) answer: Answer,
    /// The pipe of a build that starts.
    pub(super) pipe: Option<Pipe>,
    /// The threads in use by then, without those of the jobs that the running build gave back.
    pub(super) in_use: u32,
}

impl Turns {
    /// Jobs already in flight keep their tokens. As each finishes, pay down
    /// the excess under the same lock that admits another job. Only the rest
    /// can be read by the tool again.
    pub fn recycle(
        &self,
        returned: u32,
        supply: impl FnOnce(u32) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let mut held = self.store.lock()?;
        // A return usually passes straight through without a single change.
        // Inspect a private table in place instead of copying it per token.
        let mut shared = None;
        let table = match held.inside.as_deref_mut() {
            Some(local) => local,
            None => shared.insert(read(&held)?),
        };
        let Some(jobs) = table.jobs() else {
            return Ok(());
        };
        let due = table.over().min(returned);
        if due > 0 {
            table.resize(jobs - due);
            if let Some(updated) = shared {
                write(&mut held, &updated)?;
            }
        }
        // Publish under the same lock. A concurrent reduction must see
        // these tokens before it decides how much can be reclaimed.
        if returned > due {
            supply(returned - due).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Changes the table by one `step`, and the tokens of the running build with it.
    pub(super) fn change(
        &self,
        step: impl FnOnce(&Table) -> Result<(Table, Answer), String>,
    ) -> Result<Changed, String> {
        // Every look takes the lock: a file read without it may be the one a writer has just
        // replaced, which then has no name left and cannot be shown to be the run's own.
        // On a failed publication release the table lock before dropping
        // a new pipe, whose return reader can need that same lock.
        let pipe;
        let mut held = self.store.lock()?;
        let mut table = read(&held)?;
        table.expire(boot_ms());
        let (mut next, answer) = step(&table)?;
        if table.refused().is_none()
            && let Some(why) = next.refused()
        {
            self.store.folder.write_once(REFUSED, why.as_bytes())?;
        }
        pipe = self.feeds(&table, &mut next);
        let before = table.jobs().or(next.jobs()).unwrap_or(0);
        let more = next.jobs().map_or(0, |now| now.saturating_sub(before));
        if more > 0 {
            next.tells(more);
        }
        if next != table {
            write(&mut held, &next)?;
        }
        // Only what the table charges by now may start. The table says so until the build has the
        // tokens, so whoever comes after a process that died here knows that it may not have them.
        if more > 0 {
            match self.feed.add(self.store.folder.path(), more) {
                Ok(()) => next.told(),
                Err(_) => {
                    next.resize(before);
                    next.tells(0);
                }
            }
            write(&mut held, &next)?;
        }
        Ok(Changed {
            answer,
            pipe,
            in_use: next.in_use(),
        })
    }

    /// Makes, takes or removes tokens of the running build, as the step from `table` to `next` asks.
    /// Gives the pipe of a build that starts.
    fn feeds(&self, table: &Table, next: &mut Table) -> Option<Pipe> {
        let folder = self.store.folder.path();
        match (table.jobs(), next.jobs()) {
            // Without a pipe the build keeps the jobs it starts with.
            (None, Some(jobs)) => match self.feed.make(folder, jobs.saturating_sub(1), self) {
                Ok(pipe) => return Some(pipe),
                Err(_) => next.fixed(),
            },
            (Some(_), None) => self.feed.remove(folder),
            (Some(jobs), Some(_)) if next.over() > 0 => {
                // What cannot be taken stays charged.
                let taken = self.feed.take(folder, next.over()).unwrap_or(0);
                next.resize(jobs.saturating_sub(taken));
            }
            _ => {}
        }
        None
    }
}

/// The table that this process, which holds it, finds there.
pub(super) fn read(held: &Locked<'_>) -> Result<Table, String> {
    if let Some(table) = held.inside.as_deref() {
        return Ok(table.clone());
    }
    let fault = |why: &str| format!("the run's memory table {why}");
    let bytes = held.read()?.ok_or_else(|| fault("is missing"))?;
    let table: Table =
        serde_json::from_slice(&bytes).map_err(|why| fault(&format!("cannot be read: {why}")))?;
    if !table.known() {
        return Err(fault("is another version's"));
    }
    Ok(table)
}

pub(super) fn write(held: &mut Locked<'_>, table: &Table) -> Result<(), String> {
    if let Some(local) = held.inside.as_deref_mut() {
        local.clone_from(table);
        return Ok(());
    }
    let bytes = serde_json::to_vec(table).map_err(|why| why.to_string())?;
    held.write(&bytes)
}
