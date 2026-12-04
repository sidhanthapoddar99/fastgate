//! Schedule independent file launches within the existing target width and memory grant.

use super::{Batch, Request, target};
use crate::case::{CaseResult, Reported};
use crate::command::per_file::{Completed, Launch, scratch_key};
use crate::contract::{CasePriority, Listing};
use crate::driver::{CaseEvent, Event};
use crate::folder::Folder;
use crate::process::{FileLog, redact::Redactor, scope::Slice};
use fastgate_config::PerFile;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) struct Group<'a, 'r> {
    req: &'a Request<'r>,
    t: &'a target::In<'r>,
    settings: &'a PerFile,
    folder: Folder,
    log: FileLog,
    redactor: Redactor,
    deadline: Instant,
    case_cap: Duration,
    pub(super) slice: Option<Slice>,
}

impl<'a, 'r> Group<'a, 'r> {
    pub(super) fn new(
        req: &'a Request<'r>,
        t: &'a target::In<'r>,
        settings: &'a PerFile,
        log_name: &str,
    ) -> fastgate_diag::Result<Self> {
        let bad = |why| Diagnostic::error(&code::CANNOT_START, why);
        let folder = t.dir.claim_child(t.name).map_err(bad)?;
        let log = FileLog::create(t.dir, log_name)?;
        let deadline = Instant::now()
            .checked_add(t.run.timeout)
            .ok_or_else(|| bad("the per-file target deadline overflowed".to_owned()))?;
        let case_cap = t.run.budget.map_or(t.run.timeout, |budget| {
            t.run.timeout.min(budget.saturating_mul(3))
        });
        Ok(Self {
            req,
            t,
            settings,
            folder,
            log,
            redactor: crate::session::run_redactor(req.config, req.filter),
            deadline,
            case_cap,
            slice: target::target_slice(t),
        })
    }

    pub(super) fn collect(
        &self,
        selection: &Listing,
        credited: &[String],
        log: &Path,
        progress: &mut dyn FnMut(Event<'_>),
    ) -> Batch {
        let Listing::Cases(files) = selection else {
            return Batch::default();
        };
        let mut batch = Batch::default();
        for file in credited {
            let mut row = CaseResult::new(crate::CaseId(file.clone()), Reported::Passed, None);
            row.retries = Some(0);
            row.reused = true;
            batch.rows.push(row);
        }
        let history = self
            .req
            .priorities
            .get(self.t.name)
            .map_or(&[][..], |priorities| priorities.bundled.as_slice());
        let mut jobs = schedule(files, credited, history).into_iter();
        if self.slice.is_some() {
            self.parallel(&mut jobs, &mut batch, log, progress);
        } else {
            // The unguarded subreaper owns the whole process tree, so it can retire
            // one file safely only when no other file is running.
            for (index, file) in jobs.by_ref() {
                let done = self
                    .launch(index, file)
                    .map_or_else(|fault| Completed::stopped(*fault), Launch::execute);
                let first = self.req.fail_fast && done.verified_failure();
                self.case(&mut batch, done, first, log, progress);
                if first {
                    break;
                }
            }
        }
        batch
            .deferred
            .extend(jobs.map(|(_, file)| crate::CaseId(file.to_owned())));
        batch.retire();
        batch
    }

    fn parallel<'f>(
        &'f self,
        mut jobs: impl Iterator<Item = (usize, &'f str)>,
        batch: &mut Batch,
        log: &Path,
        progress: &mut dyn FnMut(Event<'_>),
    ) {
        let width = crate::test_width(self.settings.threads, self.t.share.width()).max(1) as usize;
        let stopped = AtomicBool::new(false);
        let fail_fast = self.req.fail_fast;
        std::thread::scope(|scope| {
            let (send, receive) = mpsc::sync_channel::<(Completed, bool)>(width);
            let mut active = 0;
            loop {
                while active < width && !stopped.load(Ordering::Acquire) {
                    let Some((index, file)) = jobs.next() else {
                        break;
                    };
                    let ready = self.launch(index, file);
                    if stopped.load(Ordering::Acquire) {
                        batch.deferred.push(crate::CaseId(file.to_owned()));
                        break;
                    }
                    let worker = send.clone();
                    let stopped = &stopped;
                    match ready.and_then(|ready| {
                        std::thread::Builder::new()
                            .spawn_scoped(scope, move || {
                                let done = catch_unwind(AssertUnwindSafe(|| ready.execute()))
                                    .unwrap_or_else(|_| panicked());
                                let first = fail_fast
                                    && done.verified_failure()
                                    && !stopped.swap(true, Ordering::AcqRel);
                                let _ = worker.send((done, first));
                            })
                            .map_err(|why| {
                                Diagnostic::error(&code::CANNOT_START, why.to_string()).into()
                            })
                    }) {
                        Ok(_) => active += 1,
                        Err(why) => {
                            self.case(batch, Completed::stopped(*why), false, log, progress)
                        }
                    }
                }
                if active == 0 {
                    break;
                }
                let (done, first) = receive.recv().expect("a scoped file launcher reports once");
                active -= 1;
                self.case(batch, done, first, log, progress);
            }
        });
    }

    fn case(
        &self,
        batch: &mut Batch,
        done: Completed,
        first: bool,
        log: &Path,
        progress: &mut dyn FnMut(Event<'_>),
    ) {
        if let Some(result) = &done.row {
            if first {
                batch.fence(self.req, &result.id);
            }
            let mut shown = result.clone();
            shown.id.0 = self.redactor.apply(&shown.id.0);
            shown.output = self.redactor.apply(&shown.output);
            shown.message = shown.message.as_deref().map(|msg| self.redactor.apply(msg));
            progress(target::in_part(
                Event::Case(CaseEvent {
                    target: self.t.name,
                    part: None,
                    result: &shown,
                    filterable: true,
                    log,
                }),
                self.t.part,
            ));
        }
        batch.case(done);
    }

    fn launch<'f>(&'f self, index: usize, file: &'f str) -> fastgate_diag::Result<Launch<'f>> {
        let bad = |why| Diagnostic::error(&code::CANNOT_START, why);
        let folder = self
            .folder
            .claim_child(&format!("file-{index}"))
            .map_err(bad)?;
        let slice = self
            .slice
            .as_ref()
            .map(|slice| slice.case(index, self.deadline))
            .transpose()
            .map_err(bad)?;
        let watched = crate::session::observation::file(self.req, self.t, file)?;
        let env = watched
            .as_ref()
            .and_then(|value| value.environment.clone())
            .unwrap_or_else(|| self.t.ordinary_environment(self.req));
        let cwd = self.t.run.cwd.as_deref().unwrap_or(self.req.root);
        let mut launcher = self
            .log
            .launch(cwd, &self.t.run.wrap, &env, &folder, slice)
            .with_redactor(self.redactor.clone())
            .with_work_check(self.t.share.work_check())
            .with_unit_evidence(self.t.share.hold_unit())
            .with_lease_slice(self.req.queue_job.then(|| self.t.share.slice()).flatten());
        if let Some(watched) = watched {
            launcher = launcher.with_recorder(
                watched.recorder,
                watched.environment.is_some(),
                watched.narrow,
            );
        }
        if let Some(home) = self
            .req
            .observation
            .and_then(|plan| plan.stable_temp_home.as_deref())
        {
            launcher =
                launcher.with_stable_temp(home, self.req.root, &scratch_key(self.t.name, file));
        }
        let launcher =
            crate::session::staging::constrain_in(launcher, self.req, self.t.run, &folder)?;
        Ok(Launch {
            root: self.req.root,
            settings: self.settings,
            file,
            folder,
            scratch: self.req.scratch,
            launcher,
            deadline: self.deadline,
            case_cap: self.case_cap,
        })
    }
}

fn panicked() -> Completed {
    crate::process::owned::block_launches();
    Completed::stopped(Diagnostic::error(
        &code::INTERRUPTED,
        "a file launcher stopped unexpectedly",
    ))
}

// Start longer files first so they can overlap the short files. Stable sorting keeps
// inventory order for equal or unknown estimates and preserves each scratch index.
fn schedule<'f>(
    files: &'f [crate::CaseId],
    credited: &[String],
    history: &[CasePriority],
) -> Vec<(usize, &'f str)> {
    let durations: BTreeMap<_, _> = history
        .iter()
        .filter_map(|entry| entry.p95.map(|p95| (entry.case.0.as_str(), p95)))
        .collect();
    let mut jobs: Vec<_> = files
        .iter()
        .enumerate()
        .filter(|(_, id)| credited.binary_search(&id.0).is_err())
        .map(|(index, id)| (index, id.0.as_str()))
        .collect();
    jobs.sort_by_cached_key(|&(_, file)| Reverse(durations.get(file).copied()));
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_starts_early_without_renumbering_the_inventory() {
        let files = ["a", "b", "c", "slow"].map(|name| crate::CaseId(name.into()));
        let history = [CasePriority {
            case: files[3].clone(),
            last_failed: false,
            p95: Some(Duration::from_secs(2)),
        }];
        assert_eq!(
            schedule(&files, &["b".into()], &history),
            [(3, "slow"), (0, "a"), (2, "c")],
        );
    }
}
