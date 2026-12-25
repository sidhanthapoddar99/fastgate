//! A target of a lease the way a run holds it: the home that starts, ends and retires its work,
//! and the name of the unit that holds it.

use super::{TARGET_GRACE, comes};
use crate::capabilities::Evidence;
use crate::isolation::handle::{Census, Handle};
use crate::isolation::{Unit, group, systemd};
use crate::process::{Retire, owned};
use crate::producer::{Ending, Exited, Gate, Home, Producer, Retired, Sharing, Spec, reap};
use std::path::Path;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub(in super::super) struct Target {
    home: Home,
    handle: Handle,
}

/// A started leader, not reaped until its target retires.
pub(in super::super) struct Running(Producer);

impl Running {
    pub(in super::super) fn id(&self) -> u32 {
        self.0.id()
    }

    /// How the leader ended, once it did.
    pub(in super::super) fn ended(&self) -> Ending {
        self.0.leader.wait_ended().expect("the leader's end")
    }

    /// Waits for the leader's end and reaps it, whatever its tree still does.
    pub(in super::super) fn reaped(self) -> Ending {
        let ended = self.ended();
        reap(self.exited()).expect("reap the leader");
        ended
    }

    fn exited(self) -> Exited {
        Exited(self.0.leader)
    }
}

impl Target {
    /// The `index`th target inside `lease`.
    pub(in super::super) fn of(lease: &Unit, index: usize) -> Self {
        let home = Home::target(Some(lease), index, None, TARGET_GRACE).expect("the target's home");
        let slice = home.slice().map(|slice| Handle::Slice {
            unit: slice.name.clone(),
            dir: slice.dir().to_owned(),
            ownership: Default::default(),
        });
        let fake = || home.fake_unit().map(|unit| unit.handle().clone());
        let handle = slice.or_else(fake);
        Self {
            // A group's targets share the group itself.
            handle: handle.unwrap_or_else(|| lease.handle().clone()),
            home,
        }
    }

    pub(in super::super) fn handle(&self) -> &Handle {
        &self.handle
    }

    pub(in super::super) fn home(&self) -> &Home {
        &self.home
    }

    /// The fake unit that holds this target's work.
    pub(in super::super) fn unit(&self) -> MutexGuard<'_, Unit> {
        self.home.fake_unit().expect("a fake target")
    }

    /// What the fake unit showed about how it held and ended its work.
    pub(in super::super) fn seen(&self) -> Evidence {
        let unit = self.unit();
        unit.seen(unit.kind().retirement())
    }

    /// Starts `argv` with `env` added. `placed` sees the leader once it sits in its unit, before
    /// its workload may run.
    pub(in super::super) fn start(
        &self,
        dir: &Path,
        argv: &[String],
        env: &[(String, String)],
        placed: &mut dyn FnMut(u32),
    ) -> Running {
        static STARTS: AtomicU32 = AtomicU32::new(0);
        owned::own_scratch(dir);
        let spec = Spec {
            argv,
            env: env.to_vec(),
            unexported: &[],
            removed: &[],
            isolated: false,
            low: false,
            cwd: dir,
            marker: dir.join(format!("marker{}", STARTS.fetch_add(1, Ordering::Relaxed))),
        };
        let mut placed = |pid| {
            placed(pid);
            Ok(())
        };
        let mut gate = Gate {
            deadline: Some(Instant::now() + Duration::from_secs(60)),
            check: None,
            placed: &mut placed,
        };
        let started = self.home.start(&spec, &mut gate);
        Running(started.unwrap_or_else(|why| panic!("the workload did not start: {why:?}")))
    }

    /// Whether the target holds a process now.
    pub(in super::super) fn census(&self) -> Census {
        if let Some(unit) = self.home.fake_unit() {
            return unit.census();
        }
        let found = match &self.handle {
            Handle::Slice { dir, .. } => systemd::members::members(dir),
            _ => group::members::descendants(),
        };
        match found {
            Ok(found) if found.is_empty() => Census::Empty(self.home.kind().retirement()),
            Ok(found) => Census::Populated {
                members: u32::try_from(found.len()).ok(),
            },
            Err(why) => Census::Unreadable(why),
        }
    }

    /// Whether a census shows the target empty at its backend's bar.
    pub(in super::super) fn empty(&self) -> bool {
        let bar = self.home.kind().retirement();
        matches!(self.census(), Census::Empty(proof) if proof.meets(bar))
    }

    /// Retires the target once its leaders ended, as a run does: what they left behind is ended
    /// after the grace.
    pub(in super::super) fn retire(&self, ended: Vec<Running>, sharing: Sharing) -> Retired {
        let exited = ended.into_iter().map(Running::exited).collect();
        self.home.retire(exited, sharing)
    }

    /// Kills every process of the target, as a cap does, then retires it and checks that it is
    /// shown empty. A machine under load can take its time to end a killed process, so the kill is
    /// sent until nothing is left.
    pub(in super::super) fn end(&self, running: Vec<Running>, sharing: Sharing) {
        assert!(
            comes(|| self.home.kill().is_ok() && self.empty()),
            "the target outlived its kill"
        );
        let retired = self.retire(running, sharing);
        assert_ne!(retired.retire, Retire::Unknown, "{:?}", retired.fault);
        assert!(self.empty(), "a retired target holds a process");
    }
}
