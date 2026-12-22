//! A child allocation can only borrow from a live, kernel-verified enclosing launch.

mod claims;
pub(super) mod memory;

use super::{Queue, Request, Wait};
use crate::launch::StartWait;
use crate::store::{LaunchRecord, Liveness, Scan, Store};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{Grant, Registration, Ticket};
use fastgate_schedule::schedule::Live;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub(super) struct Parent {
    pub(super) registration: Registration,
    pub(super) grant: Grant,
    pub(super) dir: PathBuf,
}

impl Parent {
    pub(super) fn place(&self, slice: Option<&crate::scope::Slice>) -> Result<()> {
        placement(&self.registration, &self.dir, slice)
    }
}

// Cold requests leave room for four independently scheduled children of the same grant.
fn child_peer_share(total: u64) -> u64 {
    (total / 4).max(1)
}

impl Queue {
    /// A worker consumes its authenticated lease. A new invocation inside a scoped job
    /// coordinates child allocations. Explicit queue-exec inheritance keeps its old rules.
    pub fn enclosing_for_run(&mut self, worker: bool) -> Result<Option<crate::Lease>> {
        self.application = super::Application::Run;
        self.route_nested(worker)
    }

    /// Resolve the enclosing grant and share one cutoff between admission and startup.
    pub fn prepare_exec(&mut self, no_wait: bool, budget: Duration) -> Result<(Wait, StartWait)> {
        let inherited = self.route_nested(false)?.is_some();
        if no_wait {
            return Ok((Wait::No, StartWait::No));
        }
        if !inherited && self.parent.is_none() {
            let deadline = StartWait::deadline_after(budget)?;
            return Ok((Wait::Until(deadline), StartWait::Unlimited));
        }
        let (cutoff, deadline) = fastgate_base::deadline::MonotonicDeadline::after(budget)
            .and_then(|cutoff| cutoff.instant().map(|deadline| (cutoff, deadline)))
            .ok_or_else(|| {
                Diagnostic::error(
                    &code::COMMAND_NOT_RUN,
                    "the child admission deadline overflowed",
                )
            })?;
        Ok((Wait::Until(deadline), StartWait::Until(cutoff)))
    }

    /// Admit an application that requires its own retirement, even under an explicit lease.
    pub fn admit_independent(&self, mut request: Request, wait: Wait) -> Result<crate::Lease> {
        if !self.scopes || !crate::scope::available() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the application requires an independently owned systemd scope",
            )
            .into());
        }
        let mut queue = self.clone();
        queue.application = super::Application::Run;
        queue.attach_child_budget_at(&crate::machine::cgroup::own()?)?;
        request.ask.memory = queue.cold_memory_for_run(request.ask.memory)?;
        let _ = queue.fit_default_memory(&mut request)?;
        queue.admit(request, wait, &mut |_| {})
    }

    fn route_nested(&mut self, worker: bool) -> Result<Option<crate::Lease>> {
        let mut enclosing = self.enclosing()?;
        if worker && let Some(lease) = &mut enclosing {
            lease.verify_worker()?;
            return Ok(enclosing);
        }
        if let Some(own) = crate::machine::cgroup::own_in_tree()? {
            self.attach_child_budget_at(&own)?;
        }
        if worker {
            let mut lease = self.enclosing()?;
            if let Some(lease) = &mut lease {
                lease.verify_worker()?;
            }
            return Ok(lease);
        }
        if let Some(lease) = &enclosing {
            let ticket = &lease.record().ticket;
            let registration = ticket.registration();
            let parent = self.parent.as_ref().map(|parent| &parent.registration);
            let same_grant = parent == Some(&registration);
            if (ticket.explicit_share() && (parent.is_none() || same_grant))
                || (same_grant && lease.case_shares_grant())
            {
                self.parent = None;
                return Ok(enclosing);
            }
            if self.parent.is_none() {
                return Err(refused(
                    &registration,
                    "the enclosing grant needs a verified cgroup for child allocations",
                ));
            }
        }
        Ok(None)
    }

    fn attach_child_budget_at(&mut self, own: &Path) -> Result<()> {
        let Some(candidate) = own
            .ancestors()
            .find(|dir| crate::scope::Slice::from_dir(dir).is_some())
        else {
            return Ok(());
        };
        let parent = discover(&self.store, own)?;
        if parent.is_none() && Store::uses_private_fixture() {
            // Fixture queues account only for jobs in their own ledger. Scope placement still
            // nests their launchers under the caller's slice, which keeps the outer cap in force.
            return Ok(());
        }
        self.parent = Some(parent.ok_or_else(|| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "the enclosing fastgate scope {} has no verified grant",
                    candidate.display()
                ),
            )
        })?);
        Ok(())
    }

    /// The hard memory ceiling for independently scheduled child jobs.
    pub fn child_memory_budget(&self) -> Option<u64> {
        self.parent.as_ref().map(|parent| parent.grant.memory)
    }

    /// The thread share for one child of a verified enclosing grant under the cold peer policy.
    pub fn child_thread_share(&self) -> Option<u32> {
        self.parent
            .as_ref()
            .map(|parent| child_peer_share(u64::from(parent.grant.threads)) as u32)
    }

    /// Size an unmeasured workload inside its enclosing grant while leaving room for peers.
    pub fn cold_memory_for_run(&self, preferred: u64) -> Result<u64> {
        let Some(parent) = &self.parent else {
            return Ok(preferred);
        };
        let room = self.child_memory_room(parent)?;
        Ok(preferred
            .min(child_peer_share(parent.grant.memory))
            .min(room))
    }

    fn child_memory_room(&self, parent: &Parent) -> Result<u64> {
        let room = self
            .store
            .child_request_limit(&parent.registration)?
            .min(parent.grant.memory);
        if room == 0 {
            return Err(refused(
                &parent.registration,
                "its own memory use leaves no room for a child allocation",
            ));
        }
        Ok(room)
    }

    pub(super) fn check_child_request(&self, request: &Request) -> Result<()> {
        let Some(parent) = &self.parent else {
            return Ok(());
        };
        let lease = verify(&self.store, &parent.registration, &parent.dir)?;
        let why = if request.ask.memory > lease.grant.memory {
            format!(
                "it needs {} but the enclosing grant holds {}",
                fastgate_base::format::bytes(request.ask.memory),
                fastgate_base::format::bytes(lease.grant.memory)
            )
        } else if request.ask.alone && !lease.ticket.ask.alone {
            "it asks to run alone and its enclosing grant does not hold exclusivity".into()
        } else {
            let scan = self.store.scan()?;
            scan.require_complete()?;
            claims::check(&scan, &request.ask, &parent.registration, &request.run)?;
            let room = self
                .store
                .permanent_child_limit(&scan, &parent.registration)?;
            return memory::check_request(
                &parent.registration,
                &request.run,
                request.ask.memory,
                room,
            );
        };
        Err(impossible(&parent.registration, &request.run, &why))
    }

    pub(super) fn verify_child_ticket(&self, ticket: &Ticket) -> Result<()> {
        if let Some(registration) = ticket.allocation_parent() {
            let dir = self
                .parent
                .as_ref()
                .filter(|parent| parent.registration == *registration)
                .ok_or_else(|| refused(registration, "the child lost its enclosing grant"))?;
            verify(&self.store, registration, &dir.dir)?;
        }
        Ok(())
    }
}

fn nearest<'a>(scan: &'a Scan, own: &Path) -> Result<Option<&'a Live>> {
    scan.require_complete()?;
    Ok(scan
        .leases
        .iter()
        .filter(|live| live.slice.as_ref().is_some_and(|dir| own.starts_with(dir)))
        .max_by_key(|live| live.slice.as_ref().map(|dir| dir.components().count())))
}

fn discover(store: &Store, own: &Path) -> Result<Option<Parent>> {
    let _admission = store.admission()?;
    let scan = store.scan()?;
    let Some(live) = nearest(&scan, own)? else {
        return Ok(None);
    };
    let dir = live.slice.as_ref().expect("a matched slice");
    let registration = live.lease.ticket.registration();
    let lease = verify(store, &registration, dir)?;
    Ok(Some(Parent {
        registration,
        grant: lease.grant,
        dir: dir.clone(),
    }))
}

fn verify(
    store: &Store,
    registration: &Registration,
    dir: &Path,
) -> Result<fastgate_schedule::model::Lease> {
    verify_as(
        store,
        registration,
        dir,
        store.registered_launch(registration)?,
    )
}

/// [`verify`] by `launch`, the run's record as it was read just now.
pub(crate) fn verify_as(
    store: &Store,
    registration: &Registration,
    dir: &Path,
    launch: LaunchRecord,
) -> Result<fastgate_schedule::model::Lease> {
    if !matches!(
        crate::store::LaunchPhase::read(&launch),
        crate::store::LaunchPhase::Started { .. }
    ) || launch
        .reservation
        .is_some_and(|state| !state.has_exec_permission())
        || launch.slice_dir.as_deref() != Some(dir)
        || launch.registered != Some(registration.seq)
        || launch.ack.is_none()
        || store.cancelled(registration)?
        || store.lease_liveness(&store.lease_path(&registration.run)) != Liveness::Alive
    {
        return Err(refused(
            registration,
            "the enclosing launch is no longer running",
        ));
    }
    let pin = launch
        .slice_ownership
        .pin(dir)
        .map_err(|why| refused(registration, &why))?;
    let supervisor = launch
        .supervisor
        .ok_or_else(|| refused(registration, "the enclosing supervisor is missing"))?;
    let pin = crate::machine::cgroup::prove_membership(pin, supervisor)
        .map_err(|why| refused(registration, &why))?;
    let mut lease = store
        .read_lease(&store.lease_path(&registration.run))?
        .filter(|lease| lease.ticket.registration() == *registration)
        .ok_or_else(|| {
            refused(
                registration,
                "the lease disappeared while proving membership",
            )
        })?;
    // Only this local view is narrowed. Machine admission continues to charge the whole grant.
    lease.grant.memory = usable_memory(store, registration, pin, launch, &lease)?;
    Ok(lease)
}

/// The memory a command inside the run may use, once the kernel is shown to hold the run's slice at
/// `pin` to what the queue charges. That can be more, because it goes up before the kernel's limit,
/// and the limit before anyone may use it.
fn usable_memory(
    store: &Store,
    registration: &Registration,
    pin: crate::machine::units::Pin,
    mut launch: LaunchRecord,
    lease: &fastgate_schedule::model::Lease,
) -> Result<u64> {
    let max = crate::machine::cgroup::pinned_memory(pin)
        .map_err(|error| refused(registration, &error.to_string()))?
        .map(|memory| memory.max);
    // Without the admission lock both can go up after `launch` was read. A record read after the
    // limit covers it.
    if max > Some(launch.charged_memory(lease)?) {
        launch = store.registered_launch(registration)?;
    }
    let charged = launch.charged_memory(lease)?;
    if max.is_none_or(|max| max > charged) {
        return Err(refused(
            registration,
            "the kernel does not enforce the enclosing memory grant",
        ));
    }
    launch.runner_memory(lease)
}

fn placement(parent: &Registration, dir: &Path, slice: Option<&crate::scope::Slice>) -> Result<()> {
    let destination = slice
        .map(crate::scope::Slice::dir)
        .filter(|path| path.starts_with(dir) && path != dir)
        .ok_or_else(|| {
            refused(
                parent,
                "a child allocation needs a guarded scope beneath its grant",
            )
        })?;
    let own = crate::machine::cgroup::own()?;
    if let Some(lost) = crate::machine::cgroup::limit_outside(&own, &destination)? {
        return Err(refused(
            parent,
            &format!("the child scope would escape a limit at {}", lost.display()),
        ));
    }
    Ok(())
}

impl Store {
    /// Recheck the nearest live grant under the lock covering authorization.
    pub(crate) fn verify_inherited(&self, scan: &Scan, registration: &Registration) -> Result<()> {
        let record = self.registered_launch(registration)?;
        // With no cgroup tree no grant is held in one, so none can be nearer.
        if let Some(own) = crate::machine::cgroup::own_in_tree()? {
            verify_nearest(scan, &own, registration, record.slice_dir.is_some())?;
        }
        let held = crate::store::LaunchPhase::read(&record)
            .unit()
            .filter(|unit| unit.holder().is_some())
            .cloned();
        if let Some(dir) = &record.slice_dir {
            verify(self, registration, dir)?;
        } else if let Some(unit) = held {
            if !crate::lease::member_of(&unit)? {
                return Err(refused(
                    registration,
                    "the process is outside the enclosing unit",
                ));
            }
        } else if !crate::machine::units::group::members::within(record.group)
            .map_err(|why| refused(registration, &why))?
        {
            return Err(refused(
                registration,
                "the process is outside the enclosing group",
            ));
        }
        Ok(())
    }
}

fn verify_nearest(
    scan: &Scan,
    own: &Path,
    registration: &Registration,
    scoped: bool,
) -> Result<()> {
    match nearest(scan, own)? {
        Some(live) if live.lease.ticket.registration() == *registration => Ok(()),
        None if !scoped => Ok(()),
        _ => Err(refused(
            registration,
            "it is no longer the nearest verified grant",
        )),
    }
}

impl Store {
    pub(crate) fn verify_child_launch(
        &self,
        ticket: &Ticket,
        slice: Option<&crate::scope::Slice>,
    ) -> Result<()> {
        let Some(parent) = ticket.allocation_parent() else {
            return Ok(());
        };
        let dir = self
            .registered_launch(parent)?
            .slice_dir
            .ok_or_else(|| refused(parent, "the enclosing slice is missing"))?;
        placement(parent, &dir, slice)?;
        verify(self, parent, &dir)?;
        Ok(())
    }

    pub(crate) fn verify_child_authorization(&self, ticket: &Ticket) -> Result<()> {
        if let Some(parent) = ticket.allocation_parent() {
            let dir = self
                .registered_launch(parent)?
                .slice_dir
                .ok_or_else(|| refused(parent, "the enclosing slice is missing"))?;
            verify(self, parent, &dir)?;
        }
        Ok(())
    }
}

fn impossible(
    registration: &Registration,
    run: &fastgate_base::RunId,
    why: &str,
) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::NEVER_FITS,
        format!(
            "run {run} under {} can never start: {why}",
            registration.run
        ),
    )
    .into()
}

pub(super) fn refused(registration: &Registration, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("cannot borrow from run {}: {why}", registration.run),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_child_thread_share_tracks_the_verified_parent_width() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let limits = fastgate_schedule::Limits::test_defaults();
        let mut queue = Queue::new(store, limits);
        assert_eq!(queue.child_thread_share(), None);
        for (threads, share) in [(1, 1), (4, 1), (7, 1), (8, 2), (12, 3), (16, 4), (32, 8)] {
            queue.parent = Some(Parent {
                registration: Registration {
                    run: fastgate_base::RunId::new("parent").unwrap(),
                    seq: 1,
                    ledger_root: None,
                },
                grant: Grant {
                    reserve: None,
                    threads,
                    memory: 4 << 30,
                    at_ms: 0,
                    order: None,
                },
                dir: dir.path().to_owned(),
            });
            assert_eq!(queue.child_thread_share(), Some(share), "{threads} threads");
        }
    }

    #[test]
    fn a_private_fixture_keeps_its_queue_under_a_foreign_scope() {
        const FIXTURE: &str = "FG_TEST_FOREIGN_QUEUE_ROOT";
        if let Some(path) = std::env::var_os(FIXTURE) {
            let store = Store::at(Path::new(&path)).expect("fixture ledger");
            let limits = fastgate_schedule::Limits::test_defaults();
            let mut queue = Queue::new(store, limits);
            let root = queue.store.root().to_path_buf();
            let own = Path::new(
                "/sys/fs/cgroup/app-fastgate_foreign_300_123456789abcd_0.slice/producer.scope",
            );
            queue
                .attach_child_budget_at(own)
                .expect("an isolated fixture must not look for a grant outside its ledger");
            assert!(queue.parent.is_none());
            assert_eq!(queue.store.root(), root);
            return;
        }
        let fixture = tempfile::tempdir().expect("fixture runtime");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "admit::child::tests::a_private_fixture_keeps_its_queue_under_a_foreign_scope",
            ])
            .env(FIXTURE, fixture.path())
            .env(fastgate_base::env::PRIVATE_QUEUE_ENV, fixture.path())
            .output()
            .expect("run under an isolated test environment");
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Built on cgroup files; a host with no cgroup tree reads none of them.
    #[cfg(all(test, target_os = "linux"))]
    mod cgroup_names {
        use super::*;

        #[test]
        fn a_named_fastgate_ancestor_without_a_verified_grant_is_an_error() {
            if Store::uses_private_fixture() {
                let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
                    .args([
                        "--exact",
                        "admit::child::tests::cgroup_names::a_named_fastgate_ancestor_without_a_verified_grant_is_an_error",
                    ])
                    .env_remove(fastgate_base::env::PRIVATE_QUEUE_ENV)
                    .output()
                    .expect("run without the surrounding suite's private queue");
                let said = String::from_utf8_lossy(&output.stdout);
                // A name that matches no test also ends with success.
                assert!(
                    output.status.success() && said.contains("1 passed"),
                    "{said}{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                return;
            }
            let path = tempfile::tempdir().unwrap();
            let store = Store::at(path.path()).unwrap();
            let limits = fastgate_schedule::Limits::test_defaults();
            let mut queue = Queue::new(store, limits);
            let unit = fastgate_exec::isolation::unit_name::component('q', "missing");
            let own = format!("/sys/fs/cgroup/app-{unit}.slice/producer.scope");
            let why = queue.attach_child_budget_at(Path::new(&own)).unwrap_err();
            assert_eq!(why.code.id, code::COMMAND_NOT_RUN.id);
            assert!(why.cause.contains(&unit) && why.cause.contains("no verified grant"));
        }
    }
}
