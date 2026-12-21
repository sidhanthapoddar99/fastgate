//! A listing, build or omitted case never borrows the case's private state.
use super::{Batch, In, Request, ResourceGrant, Workers};
mod native;
use crate::process::Launcher;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

pub(crate) struct Cases<'a> {
    batch: Batch<'a>,
    // Borrow the handoff only. The owner keeps the process handles.
    capture: &'a Arc<super::Session>,
    deferred: &'a [(String, Option<String>)],
    faults: &'a Mutex<Vec<String>>,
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
            faults: &parent.case_faults,
            exports: &parent.exports,
            loss: &parent.loss,
            batch: Batch::new(req, t, loaded, grant, parent.until),
            target: t.name,
            run: t.run,
            width: loaded.case_limit(t.run),
        }
    }
    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn open(
        &self,
        label: &str,
        launcher: &Launcher,
    ) -> fastgate_diag::Result<Instance<'_>> {
        let failed = |why: String| {
            Diagnostic::error(&CANNOT_START, format!("resource for {label}: {why}")).boxed()
        };
        if !lock(self.faults).is_empty() {
            return Err(failed("earlier case did not retire cleanly".into()));
        }
        let mut workers = Workers::with_capture(self.capture.clone(), self.batch.until);
        workers.exports.clone_from(self.exports);
        workers.loss.extend_from_slice(self.loss);
        let mut instance = Instance {
            grant: self.batch.grant,
            faults: self.faults,
            workers: Some(workers),
        };
        if let Err(why) = self.start(label, launcher, instance.active()) {
            instance.close(true);
            return Err(failed(why));
        }
        Ok(instance)
    }

    fn start(&self, label: &str, launcher: &Launcher, workers: &mut Workers) -> Result<(), String> {
        self.batch.check_ready(workers)?;
        for (name, proof) in self.deferred {
            self.batch
                .start_private(name, label, proof.as_deref(), workers, None)?;
        }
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
    faults: &'a Mutex<Vec<String>>,
    workers: Option<Workers>,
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
        let workers = self.workers.take().expect("open case");
        // A sibling case can still be running. Only the target retires the group.
        let faults = workers.finish(Some(self.grant), gone, false);
        if !faults.is_empty() {
            lock(self.faults).extend(faults);
        }
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        if let Some(workers) = self.workers.take() {
            lock(self.faults).push("resource case interrupted before retirement".into());
            let faults = workers.finish(Some(self.grant), false, false);
            lock(self.faults).extend(faults);
        }
    }
}
