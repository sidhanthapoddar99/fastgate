//! Use the ordinary test coordinator inside the ladder's machine grant.

use super::machine::last_round;
use super::{Stands, machine};
use crate::commands::ladder::{Admission, TARGET};
use crate::commands::queue::project::Checkout;
use crate::commands::resources::funding;
use crate::frame::events::worker::Tells;
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_base::{RunId, started::Mark};
use fastgate_queue::history::WorkloadHistory;
use fastgate_queue::{Lease, Queue};
use fastgate_run::verdict_cache::{Answered, Waited};
use fastgate_schedule::Request;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::time::SystemTime;

/// The queue request of a gate, and the history of the gates before it, for what this one teaches.
pub(in crate::commands) fn gate_request(
    (queue, home): (&Queue, &Home),
    loaded: &Loaded,
    project: &ProjectId,
    (picked, selection): (&Picked, &[String]),
    run: &RunId,
    admission: Admission,
    warnings: &mut Vec<fastgate_diag::Diagnostic>,
) -> Result<(Request, Option<WorkloadHistory>), Failure> {
    let opened = Checkout::new(&loaded.root);
    let work = machine::Work {
        selection,
        ..work(loaded, project, picked, run, &opened)
    };
    let mut request = machine::request(queue, &work)?;
    let Admission {
        cap,
        test_only,
        raise,
    } = admission;
    request.target = TARGET.into();
    request.checkout_cap = cap;
    size_suite(queue, home, &work, &mut request, test_only)?;
    let width = width(loaded, picked, test_only);
    let taught = machine::forecast::gate(queue, &work, width, &mut request)?;
    let (history, narrower) = taught.unzip();
    // A gate in the place of a stopped one says so itself.
    match raise {
        Some(raise) => raise.apply(queue, &mut request)?,
        None => warnings.extend(narrower.flatten()),
    }
    let history = machine::forecast::fund(queue, &work, &mut request, history)?;
    if let Some(memory) = cap.memory {
        request.ask.memory = request.ask.memory.min(memory);
    }
    warnings.extend(queue.fit_shared_default_memory(&mut request)?);
    Ok((request, history))
}

/// The most threads that a gate of the tests `picked` can use. Its native checks use any number.
pub(in crate::commands) fn width(loaded: &Loaded, picked: &Picked, test_only: bool) -> u32 {
    if !test_only && !loaded.config.checks.is_empty() {
        return u32::MAX;
    }
    machine::width(loaded, &picked.targets)
}

fn size_suite(
    queue: &Queue,
    home: &Home,
    work: &machine::Work<'_>,
    request: &mut Request,
    test_only: bool,
) -> Result<(), Failure> {
    if work.picked.targets.is_empty() {
        return Ok(());
    }
    let leaves = || machine::selected_leaves(&work.loaded.config, &work.picked.targets);
    let count = leaves().count();
    // The enclosing grant must also accommodate the native checkers of a full gate.
    // Each explicit test child still asks for its own configured width.
    if !test_only || count > 1 {
        request.ask.threads_max = u32::MAX;
    } else if count == 1 {
        machine::serial_width(home, work, &mut request.ask);
    }
    let (threads, memory) = queue.stable_capacity(request)?;
    if request.checkout_cap.memory.is_some() && leaves().any(|(_, kind)| machine::is_rust(kind)) {
        request.ask.memory = memory;
        return Ok(());
    }
    request.ask.fund_leaves(count, threads, memory);
    if test_only && count > 1 {
        work.size_threads(&mut request.ask, None);
    }
    Ok(())
}

/// The test rung of a gate.
pub(in crate::commands) struct Tests<'a> {
    pub args: &'a ArgMatches,
    pub loaded: &'a Loaded,
    pub picked: &'a Picked,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    /// Whether the targets that always run keep a pass here for a later run, and may be answered from
    /// one before this run asks the queue.
    pub whole: bool,
    /// The commit checked out, `None` when it could not be read.
    pub commit: Option<&'a str>,
    /// Whether this rung may borrow the threads the reserve keeps free. Only the tests do.
    pub borrows: bool,
    /// The way to the gate's view for this rung, when somebody reads it.
    pub tells: Option<Tells<'a>>,
    /// What the gate waited for in vain, for each of its looks and the runs that follow.
    pub waited: &'a RefCell<Waited>,
}

impl Tests<'_> {
    /// What the stored passes of the gate's tests answer, for a gate that would ask `queue`. Those
    /// in `drawn` run fresh although a pass matches, because an earlier look of the gate drew them.
    pub(in crate::commands) fn look(&self, queue: &Queue, drawn: &BTreeSet<String>) -> Answered {
        self.looked(queue, drawn, false)
    }

    /// The same for a gate that has nothing else to run. A target that always runs is then
    /// answered from a pass no older than a day.
    pub(in crate::commands) fn look_at_all(
        &self,
        queue: &Queue,
        drawn: &BTreeSet<String>,
    ) -> Answered {
        self.looked(queue, drawn, self.whole)
    }

    fn looked(&self, queue: &Queue, drawn: &BTreeSet<String>, answers_always: bool) -> Answered {
        let own = self.picked.targets.iter();
        let earlier = Answered {
            sampled: own.filter(|name| drawn.contains(*name)).cloned().collect(),
            waited: self.waited.borrow().clone(),
            ..Answered::default()
        };
        let answered = self.with(self.picked, Some(&earlier), |work| {
            let work = machine::Work {
                answers_always,
                ..*work
            };
            let mut answered = work.look(self.home, queue, |_| {});
            work.carries(&mut answered);
            answered
        });
        self.waited.borrow_mut().learn(&answered.waited);
        answered
    }

    /// Recheck the command passes after admission, before any command runs.
    pub(in crate::commands) fn confirm_commands(&self, queue: &Queue, earlier: &Answered) -> bool {
        self.with(self.picked, Some(earlier), |work| {
            work.confirm_commands(self.home, queue, earlier)
        })
    }

    /// Reports the rung from `answered` alone, which holds every one of its targets.
    pub(in crate::commands) fn reused(
        &self,
        ctx: &Ctx<'_>,
        answered: &Answered,
    ) -> Result<Outcome, Failure> {
        self.with(self.picked, Some(answered), |work| {
            machine::look::finished(&coordinator(ctx), self.home, work, answered, Vec::new())
        })
    }

    /// Whether each pass in `answered` still holds, for a gate that waited since it read them. A run
    /// in another worktree ends one when its own test turns red over the same files.
    pub(in crate::commands) fn still_answered(&self, answered: &Answered) -> bool {
        let picked = Picked {
            targets: answered.passes.keys().cloned().collect(),
            ..self.picked.clone()
        };
        let moved = self.with(&picked, Some(answered), |work| {
            work.answers_moved(self.home, Stands::Outside)
        });
        moved.is_empty()
    }
}

/// Result of running a gate rung under the current lease.
pub(in crate::commands) enum GateRun {
    Done(Box<Outcome>),
    /// A check that started late needs a service whose memory is not reserved on the current lease.
    ReserveServices,
}

impl GateRun {
    pub(in crate::commands) fn done(outcome: Outcome) -> Self {
        Self::Done(Box::new(outcome))
    }
}

impl Tests<'_> {
    /// Runs what `answered` leaves of the rung inside the gate's `lease`. `looked` was taken before
    /// `answered` was settled.
    pub(in crate::commands) fn run(
        &self,
        ctx: &Ctx<'_>,
        (queue, lease): (&Queue, &Lease),
        (answered, looked): (&Answered, Mark),
    ) -> Result<GateRun, Failure> {
        if !self.left(answered).targets.is_empty() {
            let GateRun::Done(outcome) = self.round(ctx, (queue, lease), answered)? else {
                return Ok(GateRun::ReserveServices);
            };
            let hooks = last_round::Hooks {
                always: |name: &str| fastgate_run::verdict_cache::always_runs(self.loaded, name),
                look: || self.look(queue, &BTreeSet::new()),
                again: |answered: Answered| match self.round(ctx, (queue, lease), &answered)? {
                    GateRun::Done(outcome) => Ok(Some(*outcome)),
                    GateRun::ReserveServices => Ok(None),
                },
                recheck: |left: &[String]| {
                    self.with(self.picked, None, |work| {
                        work.leaves_moved(self.home, left, Stands::Inside)
                    })
                },
            };
            let ctx = coordinator(ctx);
            return match last_round::after_or(&ctx, *outcome, &self.picked.targets, hooks)? {
                Some(outcome) => Ok(GateRun::done(outcome)),
                None => Ok(GateRun::ReserveServices),
            };
        }
        // `answered` speaks for the checkout as it was looked at, so it is looked at again only
        // after a process ran that may have written a file.
        let moved = if looked.quiet() {
            Default::default()
        } else {
            self.with(self.picked, Some(answered), |work| {
                work.answers_moved(self.home, Stands::Inside)
            })
        };
        if moved.is_empty() {
            return self.reused(ctx, answered).map(GateRun::done);
        }
        let mut answered = answered.clone();
        answered.passes.retain(|name, _| !moved.contains_key(name));
        let GateRun::Done(outcome) = self.round(ctx, (queue, lease), &answered)? else {
            return Ok(GateRun::ReserveServices);
        };
        let mut reasons = Vec::new();
        for change in moved.values() {
            let what = super::machine::again::what_changed(change);
            if !reasons.contains(&what) {
                reasons.push(what);
            }
        }
        let left = answered.left(&self.picked.targets);
        last_round::ended(&coordinator(ctx), *outcome, &left, &reasons, |_| ()).map(GateRun::done)
    }

    /// Runs once what `answered` leaves of the rung.
    fn round(
        &self,
        ctx: &Ctx<'_>,
        (queue, lease): (&Queue, &Lease),
        answered: &Answered,
    ) -> Result<GateRun, Failure> {
        let mut answered = answered.clone();
        let mut waited = self.waited.borrow().clone();
        waited.learn(&answered.waited);
        answered.waited = waited;
        let answered = &answered;
        let left = self.left(answered);
        if !funding::covers_targets(self.loaded, self.home, self.project, &left.targets, lease)? {
            return Ok(GateRun::ReserveServices);
        }
        let outcome = self.with(&left, Some(answered), |work| {
            if let Some(tells) = self.tells {
                tells.answered(answered.passes.keys());
                tells.left(work.picked.targets.iter().map(String::as_str));
            }
            let work = (work, self.borrows, self.tells);
            machine::gate_launch(&coordinator(ctx), self.home, queue, lease, work)
        });
        // A target may have made what a tool waited for.
        self.waited.borrow_mut().reopen();
        outcome.map(GateRun::done)
    }

    /// What `answered` leaves of the rung.
    pub(in crate::commands) fn left(&self, answered: &Answered) -> Picked {
        machine::look::left(self.picked, answered)
    }

    fn with<T>(
        &self,
        left: &Picked,
        answered: Option<&Answered>,
        then: impl FnOnce(&machine::Work<'_>) -> T,
    ) -> T {
        let command = test_command(self.args, self.picked, self.whole);
        let rerun = super::rerun_of(self.args);
        let run = RunId::generate();
        let opened = Checkout::new(&self.loaded.root);
        let selection = &self.picked.targets;
        then(&machine::Work {
            selection,
            answered,
            commit: self.commit,
            worker_command: Some(&command),
            args: Some(self.args),
            rerun: &rerun,
            explain_cache: self.args.get_flag("why"),
            fail_fast: super::fail_fast::on(self.args, &self.loaded.config),
            reuse: super::reuse::asked(self.args, &self.loaded.config).then_some(self.args),
            ..work(self.loaded, self.project, left, &run, &opened)
        })
    }
}

pub(super) fn coordinator<'a>(ctx: &Ctx<'a>) -> Ctx<'a> {
    Ctx {
        run_worker: None,
        path: vec!["run".into()],
        json: true,
        ..ctx.clone()
    }
}

fn test_command(args: &ArgMatches, picked: &Picked, whole: bool) -> Vec<OsString> {
    let mut words = vec![OsString::from("run"), OsString::from("--json")];
    for flag in ["cache", "no-cache", "why"] {
        if args.get_flag(flag) {
            words.push(format!("--{flag}").into());
        }
    }
    if whole && !args.get_flag("no-cache") {
        words.push(format!("--{}", super::reuse::KEEPS).into());
    }
    words.extend(super::fail_fast::given(args).map(OsString::from));
    words.extend(crate::commands::load_args::given(args));
    if let Some(base) = picked
        .base
        .as_ref()
        .filter(|_| !picked.rust_scopes.is_empty())
    {
        // The child recomputes the scoped recipe against the same commit before its lease runs.
        words.extend(["--changed".into(), base.into()]);
    }
    words.push("--".into());
    words.extend(picked.targets.iter().map(OsString::from));
    words
}

pub(super) fn work<'a>(
    loaded: &'a Loaded,
    project: &'a ProjectId,
    picked: &'a Picked,
    run: &'a RunId,
    checkout: &'a Checkout,
) -> machine::Work<'a> {
    machine::Work {
        loaded,
        project,
        picked,
        selection: &picked.targets,
        answered: None,
        filter: None,
        run_id: run.as_str(),
        commit: None,
        started: SystemTime::now(),
        rerun: "fastgate run",
        // The supervisor of the whole run holds the checkout for the worker.
        fail_fast: loaded.config.fail_fast,
        explain_cache: false,
        worker_command: None,
        write_cap: None,
        checkout,
        args: None,
        reuse: None,
        answers_always: false,
        audit: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_queue::{Probe, Store};
    use fastgate_schedule::Machine;
    use fastgate_schedule::{Cap, Limits};
    use fastgate_workspace::config::{Find, LoadOptions, test_project};

    fn fixture() -> (tempfile::TempDir, Loaded, Queue) {
        const BOUNDARY: &str =
            "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n";
        let fixture = tempfile::tempdir().unwrap();
        test_project::write(fixture.path(), &[("boundaries/fixture.yaml", BOUNDARY)]);
        let find = Find::Upward(fixture.path().to_owned());
        let loaded = fastgate_workspace::config::load(&LoadOptions::files_only(find)).unwrap();
        let store = Store::at(&fixture.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());
        queue.probe = Probe::Fixed(Machine::fixed(4, 16 << 30, 16 << 30));
        queue.scopes = false;
        queue.cgroups.clear();
        (fixture, loaded, queue)
    }

    fn request(
        queue: &Queue,
        loaded: &Loaded,
        cap: Cap,
    ) -> (Request, Vec<fastgate_diag::Diagnostic>) {
        let picked = crate::runview::named(loaded, &[]).unwrap();
        let mut warnings = Vec::new();
        let dir = tempfile::tempdir().unwrap();
        let home = Home::fixture(dir.path());
        let (request, _) = gate_request(
            (queue, &home),
            loaded,
            &ProjectId::explicit("fixture").unwrap(),
            (&picked, &picked.targets),
            &RunId::new("gate-cap").unwrap(),
            Admission {
                cap,
                test_only: false,
                raise: None,
            },
            &mut warnings,
        )
        .unwrap();
        (request, warnings)
    }

    #[test]
    fn a_small_explicit_gate_cap_does_not_ask_to_run_alone() {
        let (_fixture, loaded, queue) = fixture();
        let cap = Cap {
            threads: Some(1),
            memory: Some(1 << 20),
            ..Cap::default()
        };
        let (request, warnings) = request(&queue, &loaded, cap);
        assert_eq!(request.ask.memory, 1 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn a_gate_with_a_tight_ancestor_still_asks_for_shared_admission() {
        let (fixture, loaded, mut queue) = fixture();
        let bound = fixture.path().join("cgroup");
        std::fs::create_dir(&bound).unwrap();
        std::fs::write(bound.join("memory.max"), (8 << 20).to_string()).unwrap();
        queue.cgroups.push(bound);
        let (request, warnings) = request(&queue, &loaded, Cap::default());
        assert_eq!(request.ask.memory, 7 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].code.id,
            fastgate_diag::codes::queue::ESTIMATE_ABOVE.id
        );
        assert!(warnings[0].cause.contains("may run beside other work"));
    }
}
