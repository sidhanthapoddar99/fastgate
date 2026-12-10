//! The portable parent owns the native supervisor for the life of the recorded grant.

#[cfg(windows)]
mod console;

#[path = "../launch/result.rs"]
mod result;
#[path = "../launch/temp/usage.rs"]
mod usage;

pub use result::{Ended, Finished};
pub use usage::TempUsage;

use crate::history::Measured;
use crate::lease::Lease;
use crate::store::{Phase, Store, Worker};
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
pub(crate) use fastgate_exec::supervisor::identity;
use fastgate_exec::supervisor::{Retirement, Tree};
use fastgate_schedule::model::Registration;
use serde::Serialize;
use std::{
    io,
    process::{Command, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const GRACE: Duration = Duration::from_secs(3);

/// Portable supervision does not report a Linux payload authorization timestamp.
#[derive(Debug)]
pub struct PayloadTiming {
    _unavailable: (),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoffWait {
    pub retries: u64,
    pub wait_ms: u64,
    pub reason: String,
}

pub struct Interrupt {
    asked: Arc<AtomicBool>,
    #[cfg(unix)]
    signals: Vec<signal_hook::SigId>,
    #[cfg(windows)]
    console: Option<console::Watch>,
}

impl Interrupt {
    pub fn manual() -> Self {
        Self {
            asked: Arc::new(AtomicBool::new(false)),
            #[cfg(unix)]
            signals: Vec::new(),
            #[cfg(windows)]
            console: None,
        }
    }

    #[cfg(unix)]
    pub fn catch() -> io::Result<Self> {
        let mut flag = Self::manual();
        for signal in [
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGHUP,
        ] {
            flag.signals
                .push(signal_hook::flag::register(signal, flag.asked.clone())?);
        }
        Ok(flag)
    }

    #[cfg(windows)]
    pub fn catch() -> io::Result<Self> {
        Ok(Self {
            console: Some(console::Watch::start()?),
            ..Self::manual()
        })
    }

    /// Also asks for a stop once the run `registration` names is marked cancelled in `store`,
    /// for a coordinator that no console event reaches.
    pub fn watch_cancel(&self, store: Store, registration: Registration) -> io::Result<()> {
        crate::cancel_mark::watch(&self.asked, crate::cancel_mark::EVERY, move || {
            store.cancelled(&registration).unwrap_or(false)
        })
    }

    pub fn request(&self) {
        self.asked.store(true, Ordering::Relaxed);
    }
    pub fn requested(&self) -> bool {
        #[cfg(windows)]
        if self.console.as_ref().is_some_and(console::Watch::requested) {
            return true;
        }
        self.asked.load(Ordering::Relaxed)
    }
}

#[cfg(unix)]
impl Drop for Interrupt {
    fn drop(&mut self) {
        for signal in self.signals.drain(..) {
            signal_hook::low_level::unregister(signal);
        }
    }
}

pub enum Launch {
    Started(Box<Started>),
    NotRun(String),
}

pub struct Started {
    tree: Tree,
    store: Store,
    registration: Registration,
    phase: Phase,
    began: Instant,
}

impl Lease {
    pub fn launch_command(
        &mut self,
        command: &mut Command,
        interrupt: &Interrupt,
    ) -> Result<Started> {
        if !self.owns() {
            return Err(fault("only the owner of a queue grant may launch its tree"));
        }
        let registration = self.registration();
        if interrupt.requested() || self.store().cancelled(&registration)? {
            return Err(crate::admit::cancelled(self.run()));
        }
        if let Some(reason) = self
            .record()
            .ticket
            .disk
            .as_ref()
            .and_then(crate::disk::blocked)
        {
            return Err(fault(fastgate_schedule::reason::reason_text(&reason)));
        }
        self.store()
            .change(&registration, &Phase::Granted, Phase::Launching)?;
        if interrupt.requested() || self.store().cancelled(&registration)? {
            self.store()
                .change(&registration, &Phase::Launching, Phase::Retired)?;
            return Err(crate::admit::cancelled(self.run()));
        }
        for (name, value) in self.env() {
            command.env(name, value);
        }
        let began = Instant::now();
        #[cfg(windows)]
        let mut tree = Tree::spawn_held(
            command,
            &format!("{}-{}", registration.run, registration.seq),
            Some(self.memory()),
        )
        .map_err(fault)?;
        #[cfg(not(windows))]
        let mut tree = Tree::spawn(command, Some(self.memory())).map_err(fault)?;
        let observed = tree.identity();
        let published = tree
            .membership_key()
            .ok_or_else(|| fault("the process supervisor supplied no membership proof"))
            .and_then(|membership| {
                let phase = Phase::Running(Worker {
                    pid: observed.pid,
                    birth: observed.birth,
                    membership: membership.to_owned(),
                });
                self.store()
                    .change(&registration, &Phase::Launching, phase.clone())?;
                Ok(phase)
            });
        let phase = match published {
            Ok(phase) => phase,
            Err(error) => {
                if tree.stop().is_ok()
                    && matches!(tree.retire(Instant::now() + GRACE), Ok(Retirement::Proved))
                {
                    let _ = self
                        .store()
                        .change(&registration, &Phase::Launching, Phase::Retired);
                }
                return Err(error);
            }
        };
        // The tree is recorded, so its command may run now. A gate that cannot be opened is
        // closed instead, which ends the held command; its wait then reports that end.
        #[cfg(windows)]
        if tree.release().is_err() {
            let _ = tree.stop();
        }
        Ok(Started {
            tree,
            store: self.store().clone(),
            registration,
            phase,
            began,
        })
    }
}

impl Started {
    pub fn pid(&self) -> u32 {
        self.tree.id()
    }

    pub fn wait(self) -> Result<Finished> {
        self.wait_observed(&Interrupt::manual(), None)
    }

    pub fn wait_observed(
        mut self,
        interrupt: &Interrupt,
        deadline: Option<Instant>,
    ) -> Result<Finished> {
        let status = loop {
            if interrupt.requested() || self.store.cancelled(&self.registration)? {
                let settled = self.settle()?;
                self.tree.stop().map_err(fault)?;
                break Ended::Cancelled(settled);
            }
            if deadline.is_some_and(|end| Instant::now() >= end) {
                self.tree.stop().map_err(fault)?;
                break Ended::Retired("the command exceeded its execution deadline".to_owned());
            }
            if let Some(status) = self.tree.try_wait().map_err(fault)? {
                break Ended::Exited(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let payload_status = match status {
            Ended::Exited(exit) | Ended::Cancelled(Some(exit)) => Some(exit),
            _ => None,
        };
        let stopped_descendants = self.retire(&status)?;
        self.store
            .change(&self.registration, &self.phase, Phase::Retired)?;
        let usage = self.tree.usage();
        let wall_ms = fastgate_base::time::millis(self.began.elapsed());
        let measured = usage
            .peak_bytes
            .filter(|peak| *peak > 0)
            .map(|peak| Measured {
                at_ms: now_ms(),
                peak,
                cpu_usec: usage
                    .cpu
                    .map(|cpu| cpu.as_micros().try_into().unwrap_or(u64::MAX)),
                wall_ms,
            });
        let status = if self.tree.memory_exceeded() {
            Ended::Retired("the supervised tree exceeded its advisory memory cap".into())
        } else if stopped_descendants {
            Ended::Retired("the command left descendants that required termination".into())
        } else {
            status
        };
        Ok(Finished {
            ended: status,
            payload_status,
            wall_ms,
            payload_timing: None,
            measured,
            kernel_memory_peak: if cfg!(windows) {
                usage.peak_bytes
            } else {
                None
            },
            left: 0,
            warnings: Vec::new(),
            cap_at_peak: None,
            hard_memory_limit: false,
            memory_max_events: 0,
            temp: None,
            write_cap: None,
            handoff_wait: None,
            unmeasured: measured
                .is_none()
                .then(|| "the process supervisor reported no peak memory".to_owned()),
        })
    }

    /// Marks the run cancelled and gives a tree no console event reaches one grace to settle its
    /// partial results and exit by itself, with its exit status if it did.
    #[cfg(windows)]
    fn settle(&mut self) -> Result<Option<ExitStatus>> {
        self.store.mark_cancel(&self.registration)?;
        let end = Instant::now() + GRACE;
        while Instant::now() < end {
            if let Some(status) = self.tree.try_wait().map_err(fault)? {
                return Ok(Some(status));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(None)
    }

    /// A tree here gets the stop signal itself, so it is not waited for.
    #[cfg(not(windows))]
    fn settle(&mut self) -> Result<Option<ExitStatus>> {
        Ok(None)
    }

    fn retire(&mut self, status: &Ended) -> Result<bool> {
        if self.tree.retire(Instant::now() + GRACE).map_err(fault)? == Retirement::Proved {
            return Ok(false);
        }
        if matches!(status, Ended::Exited(_))
            && self.tree.stop().is_ok()
            && matches!(
                self.tree.retire(Instant::now() + GRACE),
                Ok(Retirement::Proved)
            )
        {
            return Ok(true);
        }
        Err(fault(format!(
            "run {}: the process tree has not been proved retired and its grant is still held",
            self.registration.run
        )))
    }
}

pub(crate) fn start_block(available: u64, reserve: u64, _: Option<f64>) -> Option<String> {
    (available < reserve).then(|| {
        format!(
            "available memory {} is below the reserve {}",
            fastgate_base::format::bytes(available),
            fastgate_base::format::bytes(reserve)
        )
    })
}

fn fault(why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why.to_string()).into()
}
