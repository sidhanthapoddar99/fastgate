//! Schedule independent file launches within the existing target width and memory grant.

use super::{Batch, Request, target};
use crate::command::per_file::{Completed, Launch};
use crate::contract::{CasePriority, Listing};
use crate::database::TargetDatabase;
use crate::driver::{CaseEvent, Event};
use crate::judge::said::Folders;
use crate::process::{FileLog, busy, clock, target_home};
use crate::running::{Looks, TestTimes};
use crate::session::environment;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::producer::{Home, Slice};
use fastgate_workspace::config::PerFile;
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
    /// The run's variables of every file's launch, made once for the target.
    env: BTreeMap<String, String>,
    folder: Folder,
    log: FileLog,
    /// On the target's [`clock`].
    deadline: Instant,
    case_cap: Duration,
    pub(super) slice: Option<Slice>,
    /// Where no cgroup slice holds the target, the target's home in the run's unit, which each
    /// file's case home nests in, so the target's unit counts every case's CPU and memory.
    home: Option<Home>,
    /// The target's test database, whose fresh copy each file's launch gets.
    cases: Option<&'a crate::session::resources::Cases<'a>>,
    database: Option<TargetDatabase<'r>>,
}

impl<'a, 'r> Group<'a, 'r> {
    pub(super) fn new(
        req: &'a Request<'r>,
        t: &'a target::In<'r>,
        settings: &'a PerFile,
        env: BTreeMap<String, String>,
        log_name: &str,
        cases: Option<&'a crate::session::resources::Cases<'a>>,
    ) -> fastgate_diag::Result<Self> {
        let bad = |why| Diagnostic::error(&code::CANNOT_START, why);
        let folder = t.dir.claim_child(t.name).map_err(bad)?;
        let log = FileLog::create(t.dir, log_name, t.share)?;
        let deadline = clock::now()
            .checked_add(t.run.timeout)
            .ok_or_else(|| bad("the per-file target deadline overflowed".to_owned()))?;
        let case_cap = t.run.budget.map_or(t.run.timeout, |budget| {
            t.run.timeout.min(budget.saturating_mul(3))
        });
        let slice = target::target_slice(t);
        let home = slice
            .is_none()
            .then(|| target_home(t.slice, t.index, t.part.map(|part| part.index)))
            .flatten();
        let by = req.languages.databases();
        // Each file's launcher starts from what `equipped` gives it, and so do the copies' hooks.
        let launch = fastgate_base::env::LaunchEnv {
            set: env.clone(),
            isolated: req.config.strict_env,
            removed: environment::removed(&t.run.env, req.config)?
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let database =
            TargetDatabase::named((t.name, t.run, launch), by, move || clock::real(deadline));
        Ok(Self {
            req,
            t,
            settings,
            env,
            folder,
            log,
            deadline,
            case_cap,
            slice,
            home,
            database,
            cases,
        })
    }

    /// The looks at the files that run, for the sampler's thread.
    pub(super) fn looks<'l>(&'l self, shown: &'l (dyn Fn(&str) -> String + Sync)) -> Looks<'l> {
        let (name, part) = (self.t.name, self.t.part);
        Looks {
            running: self.log.running(),
            target: part.map_or(name, |part| part.parent),
            part: part.map(|_| name),
            history: self.history(),
            cap: self.case_cap,
            shown,
            hears: self.req.hears,
            last: Default::default(),
        }
    }

    /// Where the time of the files went.
    pub(super) fn times(&self) -> TestTimes {
        self.log.running().times()
    }

    fn history(&self) -> &[CasePriority] {
        let priorities = self.req.priorities.get(self.t.name);
        priorities.map_or(&[][..], Vec::as_slice)
    }

    /// A reader of the target's CPU counter, for the sampler's thread: its slice's, else its
    /// home's.
    pub(super) fn reader(&self) -> impl Fn() -> busy::Reading + Sync + '_ {
        let (slice, home) = (self.slice.as_ref(), self.home.as_ref());
        move || match (slice, home) {
            (Some(slice), _) => busy::reading(Some(slice)),
            (None, Some(home)) => busy::home_reading(home),
            (None, None) => busy::reading(None),
        }
    }

    /// A reader of the memory the target's slice holds, for the same thread.
    pub(super) fn memory_reader(&self) -> impl Fn() -> Option<u64> + Sync + '_ {
        let slice = self.slice.as_ref();
        move || slice?.memory_bytes()
    }

    /// The target's peak: its slice's, else its home's, else the largest one case measured.
    pub(super) fn peak(&self, cases: Option<u64>) -> Option<u64> {
        match (&self.slice, &self.home) {
            (Some(slice), _) => slice.peak_bytes(),
            (None, Some(home)) => home.sample().peak_bytes.or(cases),
            (None, None) => cases,
        }
    }

    pub(super) fn collect(
        &self,
        selection: &Listing,
        log: &Path,
        progress: &mut dyn FnMut(Event<'_>),
    ) -> Batch {
        let Listing::Cases(files) = selection else {
            return Batch::default();
        };
        let mut batch = Batch::default();
        if let Some(cases) = self.cases {
            cases.expect(files.len());
        }
        let mut jobs = schedule(files, self.history()).into_iter();
        if self.parallel_cases() {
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
        batch.start_wait = self.log.start_wait();
        // Every file's copy was dropped when its launch ended; what is left goes with the session.
        let closed = self.database.as_ref().map(TargetDatabase::close);
        batch.faults.extend(closed.unwrap_or_default());
        if let Err(error) = self.log.publish() {
            batch.faults.push(Diagnostic::error(
                &code::CANNOT_START,
                format!("could not publish {}: {error}", log.display()),
            ));
        }
        batch
    }

    fn parallel_cases(&self) -> bool {
        fastgate_exec::producer::cases_apart(self.slice.as_ref())
    }

    fn parallel<'f>(
        &'f self,
        mut jobs: impl Iterator<Item = (usize, &'f str)>,
        batch: &mut Batch,
        log: &Path,
        progress: &mut dyn FnMut(Event<'_>),
    ) {
        let width = crate::width::test_width(self.settings.parallel, self.t.share.width())
            .min(self.cases.map_or(u32::MAX, |c| c.width()))
            .max(1) as usize;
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
            let show = |text: &str| self.req.redactor.apply(text);
            shown.id.0 = show(&shown.id.0);
            shown.output = show(&shown.output);
            shown.message = shown.message.as_deref().map(show);
            progress(target::in_part(
                Event::Case(CaseEvent {
                    target: self.t.name,
                    part: None,
                    result: &shown,
                    filterable: true,
                    log,
                    folders: Folders::of(self.req.root, self.t.run),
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
            .map(|slice| slice.case(index, clock::real(self.deadline)))
            .transpose()
            .map_err(bad)?;
        let cwd = super::super::target::start_folder(self.t.name, self.t.run, self.req.root)?;
        let (wrap, share, hidden) = (&self.t.run.wrap, self.t.share, &self.req.redactor);
        let launcher = environment::equipped(
            (self.log).launch(cwd, wrap, &self.env, &folder, slice, hidden),
            (self.req.config, self.req.languages),
            share,
            (&self.t.run.env, self.t.run.timeout),
        )?
        .with_lease_slice(self.req.queue_job.then(|| share.unit()).flatten())
        .asking(self.t.run, self.req.root);
        let launcher = match &self.home {
            Some(home) => {
                let until = clock::real(self.deadline);
                launcher.in_home(home.case(index, until).map_err(bad)?)
            }
            None => launcher,
        };
        Ok(Launch {
            root: self.req.root,
            settings: self.settings,
            file,
            folder,
            scratch: self.req.scratch,
            launcher,
            deadline: self.deadline,
            case_cap: self.case_cap,
            database: self.database.as_ref(),
            cases: self.cases,
        })
    }
}

fn panicked() -> Completed {
    fastgate_exec::process::owned::block_launches();
    let mut done = Completed::stopped(Diagnostic::error(
        &code::INTERRUPTED,
        "a file launcher stopped unexpectedly",
    ));
    done.retired = false;
    done
}

// Start longer files first so they can overlap the short files. Stable sorting keeps
// inventory order for equal or unknown estimates and preserves each scratch index.
fn schedule<'f>(files: &'f [crate::CaseId], history: &[CasePriority]) -> Vec<(usize, &'f str)> {
    let durations: BTreeMap<_, _> = history
        .iter()
        .filter_map(|entry| entry.p95.map(|p95| (entry.case.0.as_str(), p95)))
        .collect();
    let mut jobs: Vec<_> = files
        .iter()
        .enumerate()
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
            schedule(&files, &history),
            [(3, "slow"), (0, "a"), (1, "b"), (2, "c")],
        );
    }
}
