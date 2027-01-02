//! Each compiler takes its share through the same jobserver as a queued command.
//! The check's row pays for the jobs. A low-priority build may use the same
//! cores as foreground checks, but still needs them after the checks end.

use super::{Rows, Share};
use fastgate_lang_rust::builds::turn;
use fastgate_queue::run_table::Grant;
use fastgate_schedule::run_table::{Allowance, Table};

pub(super) struct Build {
    unit: usize,
    each: u64,
    jobs: u32,
    pipe: Option<(Grant, tempfile::TempDir)>,
}

impl Build {
    fn connect(&mut self, memory: u64, most: u32) -> Option<std::path::PathBuf> {
        if !fastgate_lang_rust::jobserver::AVAILABLE || most <= 1 {
            return None;
        }
        let dir = tempfile::Builder::new()
            .prefix("fastgate-jobs-")
            .tempdir()
            .ok()?;
        // The check passes the pipe as text. Keep fixed jobs if it cannot.
        dir.path().to_str()?;
        let allowance = Allowance { memory, most: None };
        let mut grant = turn::command(dir.path(), allowance, self.jobs, most)?;
        let Some(path) = grant.tokens().map(ToOwned::to_owned) else {
            let _ = grant.end();
            return None;
        };
        grant.pass();
        self.pipe = Some((grant, dir));
        Some(path)
    }

    fn resize(&mut self, table: &mut Table, width: u32) {
        let Some((grant, _)) = &self.pipe else { return };
        let member = self.unit.to_string();
        let resized = table.compiler_row(&member, self.each, width, |paid| {
            // On a failed write some tokens may already have reached the pipe.
            grant.turns.width(Some(paid)).unwrap_or(self.jobs.max(paid))
        });
        if let Some(jobs) = resized {
            self.jobs = jobs;
        }
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        if let Some((grant, _dir)) = self.pipe.take() {
            let _ = grant.end();
        }
    }
}

impl Rows<'_> {
    pub(super) fn connect(&mut self, unit: usize, share: &mut Share) {
        if let Some(build) = self.compilers.iter_mut().find(|build| build.unit == unit) {
            let most = self.needs[unit].takes.threads;
            share.pipe = build.connect(self.shared.memory, most);
        }
    }

    pub(super) fn track(&mut self, unit: usize, jobs: u32, each: u64) {
        self.compilers.push(Build {
            unit,
            each,
            jobs,
            pipe: None,
        });
    }

    pub(super) fn forget(&mut self, unit: usize) {
        self.compilers.retain(|build| build.unit != unit);
    }

    pub(super) fn resize(&mut self, width: u32) {
        for build in &mut self.compilers {
            // A reduction must take effect before we tell the queue. An
            // increase can wait until the next dispatch has taken its share.
            if !self.refill || build.jobs > width {
                build.resize(&mut self.table, width);
            }
        }
    }

    pub(super) fn held(&self) -> u32 {
        self.compilers
            .iter()
            .map(|build| build.jobs)
            .max()
            .unwrap_or_default()
            .max(self.table.in_use())
    }

    pub(super) fn building(&self) -> u32 {
        self.compilers
            .iter()
            .map(|build| {
                if build.pipe.is_some() {
                    self.needs[build.unit].takes.threads
                } else {
                    build.jobs
                }
            })
            .max()
            .unwrap_or_default()
    }
}
