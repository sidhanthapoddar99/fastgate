//! A listing, build or omitted case never borrows the case's private state.
use super::{
    Batch, In, Request, ResourceFault, ResourceGrant, Workers,
    service::{self, Shelf, Taken},
};
mod native;
use crate::process::Launcher;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Retirement {
    pub(super) setup_uncertain: bool,
    pub(super) faults: Vec<ResourceFault>,
    pub(super) startup: Vec<ResourceFault>,
    pub(super) folders: Vec<(tempfile::TempDir, super::Claimed)>,
}

impl Retirement {
    fn end(
        owner: &Mutex<Self>,
        mut workers: Workers,
        grant: Option<&dyn ResourceGrant>,
        gone: bool,
        startup: Option<ResourceFault>,
    ) {
        if !gone || workers.uncertain.load(std::sync::atomic::Ordering::Acquire) {
            // A sibling can still be running. The target will prove group
            // retirement before it removes a stranded borrower's files.
            let mut state = lock(owner);
            state
                .faults
                .push("resource case retirement unconfirmed".into());
            state.folders.append(&mut workers.folders);
        }
        let uncertain = workers.uncertain.clone();
        let (proved, ended) = workers.finish_proved(grant, gone, false);
        let unknown = uncertain.load(std::sync::atomic::Ordering::Acquire);
        let (faults, kills) = (ended.faults, ended.kills);
        if unknown || !faults.is_empty() || !kills.is_empty() || startup.is_some() {
            let mut state = lock(owner);
            state.setup_uncertain |= unknown;
            let errors = if proved {
                &mut state.startup
            } else {
                &mut state.faults
            };
            match startup {
                Some(why) => errors.push(why.then(faults)),
                None => errors.extend(faults),
            }
            super::fault::add_kills(&mut state.startup, kills);
        }
    }
}

pub(crate) struct Cases<'a> {
    batch: Batch<'a>,
    // Borrow the handoff only. The owner keeps the process handles.
    capture: &'a Arc<super::Session>,
    deferred: &'a [(String, Option<String>)],
    shelves: &'a [Arc<Shelf>],
    retirement: &'a Mutex<Retirement>,
    exports: &'a BTreeMap<String, String>,
    loss: &'a [Arc<AtomicBool>],
    target: &'a str,
    run: &'a fastgate_workspace::config::Run,
    width: u32,
}

impl<'a> Cases<'a> {
    pub(in crate::session) fn new(req: &'a Request<'a>, t: &In<'a>, parent: &'a Workers) -> Self {
        let (loaded, grant) = req
            .languages
            .resources
            .expect("resource grant held through target");
        Self {
            capture: &parent.capture,
            deferred: &parent.deferred,
            shelves: &parent.shelves,
            retirement: &parent.retirement,
            exports: &parent.exports,
            loss: &parent.loss,
            batch: Batch::new(req, t, (loaded, grant), None),
            target: t.name,
            run: t.run,
            width: loaded.case_limit(t.run, grant.case_copies()),
        }
    }
    /// Says how many tests will run, so that no more copies are made for them than they take.
    pub(crate) fn expect(&self, tests: usize) {
        for shelf in self.shelves {
            shelf.expect(tests);
        }
    }

    /// Whether each test gets something of its own.
    fn own(&self) -> bool {
        !self.deferred.is_empty() || !self.shelves.is_empty()
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    /// Starts the copies of one case, which may be used until `until`. The runner gives the time,
    /// because a target's clock can stand still while the target waits for the builds of others.
    pub(crate) fn open(
        &self,
        label: &str,
        launcher: &Launcher,
        until: Instant,
    ) -> fastgate_diag::Result<Instance<'_>> {
        let failed = |why: String| {
            Diagnostic::error(&CANNOT_START, format!("resource for {label}: {why}")).boxed()
        };
        if !lock(self.retirement).faults.is_empty() {
            return Err(failed("earlier case did not retire cleanly".into()));
        }
        let mut workers = Workers::with_capture(self.capture.clone(), until);
        workers.exports.clone_from(self.exports);
        workers.remember(self.exports.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        workers.loss.extend_from_slice(self.loss);
        let mut instance = Instance {
            grant: self.batch.grant,
            retirement: self.retirement,
            workers: Some(workers),
            taken: Vec::new(),
        };
        let started = self.copies(&mut instance).and_then(|()| {
            let started = self.start(label, launcher, &mut instance);
            started.map_err(|why| Some(why.within(|why| format!("resource for {label}: {why}"))))
        });
        if let Err(why) = started {
            // Only the target owner can append command output after
            // the runner closes its log. Keep the full, redacted fault.
            let why = why.map(|why| instance.active().protect(why));
            instance.finish(true, why);
            return Err(failed("private setup failed".into()));
        }
        Ok(instance)
    }

    /// Takes a fresh copy of each service. An error without a reason is one that another test told.
    fn copies(&self, instance: &mut Instance<'a>) -> Result<(), Option<ResourceFault>> {
        for shelf in self.shelves {
            let mut taken = shelf.take(&self.batch, !self.capture.can_overlap())?;
            instance.active().exports.append(&mut taken.exports);
            instance.taken.push((shelf, taken));
        }
        Ok(())
    }

    fn start(
        &self,
        label: &str,
        launcher: &Launcher,
        instance: &mut Instance<'a>,
    ) -> Result<(), ResourceFault> {
        let workers = instance.workers.as_mut().expect("open case");
        self.batch.check_ready(workers)?;
        for (name, proof) in self.deferred {
            self.batch
                .start_private(name, label, proof.as_deref(), workers, None)?;
        }
        if !workers.folders.is_empty() && matches!(self.run.kind, super::RunKind::Rust(_)) {
            self.batch.scratch.native_borrower()?;
        }
        service::fill(self.batch.loaded, self.run, &mut workers.exports)?;
        self.batch.check_bindings(self.target, self.run, workers)?;
        self.batch.check_ready(workers)?;
        workers
            .loss
            .extend(workers.servers.iter().map(|s| s.ended.clone()));
        let env = launcher.launch_env();
        if workers
            .exports
            .keys()
            .any(|name| env.set.keys().any(|k| name.eq_ignore_ascii_case(k)))
        {
            return Err("resource output collides with the test environment".into());
        }
        Ok(())
    }
}

pub(crate) struct Instance<'a> {
    grant: &'a dyn ResourceGrant,
    retirement: &'a Mutex<Retirement>,
    workers: Option<Workers>,
    /// The fresh copies of this test, each with where it goes back to.
    taken: Vec<(&'a Shelf, Taken)>,
}

impl Instance<'_> {
    fn active(&mut self) -> &mut Workers {
        self.workers.as_mut().expect("open case")
    }

    pub(crate) fn bind(&mut self, launcher: Launcher) -> Launcher {
        let workers = self.active();
        launcher.borrowing(
            std::mem::take(&mut workers.exports),
            workers.until,
            std::mem::take(&mut workers.loss),
        )
    }
    pub(crate) fn close(mut self, gone: bool) {
        self.finish(gone, None);
    }

    fn finish(&mut self, gone: bool, startup: Option<ResourceFault>) {
        let Some(workers) = self.workers.take() else {
            return;
        };
        for (shelf, taken) in self.taken.drain(..) {
            // A process that may still run can still use its copy, which then stays.
            if gone {
                shelf.back(taken);
            }
        }
        Retirement::end(self.retirement, workers, Some(self.grant), gone, startup);
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        self.finish(false, None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn loss_without_a_receipt_holds_private_files_until_the_group_retires() {
        private_files(false);
    }

    #[test]
    fn unconfirmed_private_setup_holds_files_past_the_case_group() {
        private_files(true);
    }

    fn private_files(stuck: bool) {
        use super::super::{Claimed, Session};
        let capture = Arc::new(Session::new().unwrap());
        let owner = Workers::with_capture(capture.clone(), std::time::Instant::now());
        let mut case = Workers::with_capture(capture, std::time::Instant::now());
        let outer = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir_in(outer.path()).unwrap();
        let file = dir.path().join("data/held");
        let data = Claimed::claim(&dir.path().join("data")).unwrap();
        std::fs::write(&file, "active borrower").unwrap();
        case.folders.push((dir, data));
        let child = stuck.then(|| {
            use std::{
                io::Read,
                process::{Command, Stdio},
            };
            let mut child = Command::new("sh")
                .args(["-c", "exec 3< \"$1\"; printf x; read line", "sh"])
                .arg(&file)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
            child
        });
        case.uncertain
            .store(stuck, std::sync::atomic::Ordering::Release);
        Retirement::end(&owner.retirement, case, None, stuck, None);
        let state = lock(&owner.retirement);
        assert!(
            !state.faults.is_empty() && file.exists(),
            "unproved case released private state"
        );
        drop(state);
        assert!(!owner.finish(None, true, false).is_empty());
        let held = file.exists();
        if let Some(mut child) = child {
            drop(child.stdin.take());
            child.wait().unwrap();
        }
        assert_eq!(held, stuck);
    }
}
