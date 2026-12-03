//! The tree recorder and held launch sample for one streaming producer.

use super::{Launcher, launch::ChildArgs, lock, scope};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_observe::{Trace, Unkeyable};
use fastgate_process::process::capture::{HeldLaunch, RecordedLaunchFacts};
use fastgate_process::sandbox::launch::explicit_recorded_prefix;
use std::{
    io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub(super) struct Capture {
    pub(super) trace: Option<Trace>,
    pub(super) facts: Option<RecordedLaunchFacts>,
    pub(super) narrow: bool,
    held: Option<HeldLaunch>,
}

impl Capture {
    pub(super) fn ordinary(trace: Option<Trace>) -> Self {
        Self {
            trace,
            facts: None,
            narrow: false,
            held: None,
        }
    }

    pub(super) fn measure(&mut self, pid: u32, deadline: Option<Instant>) -> io::Result<()> {
        if let Some(held) = self.held.take() {
            let until = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(1));
            self.facts = Some(held.measure(pid, until)?);
        }
        Ok(())
    }
}

impl Launcher {
    pub(super) fn refuse_observation(&self, why: Unkeyable) {
        if let Some(recorder) = lock(&self.recorder).as_mut() {
            recorder.refuse(why);
        }
    }

    pub(super) fn sampled_command(
        &self,
        argv: &[String],
        env: &[(String, String)],
        marker: &Path,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<Option<ChildArgs>> {
        if !self.narrow {
            return Ok(None);
        }
        let slice = lock(&self.slice).clone();
        let Some(slice) = slice.filter(|_| self.writes.is_none()) else {
            self.refuse_observation(Unkeyable::UnsupportedOperation(
                "a narrow trace needs an independent verified scope".into(),
            ));
            return Ok(None);
        };
        let mut carried = env.to_vec();
        let restore = self
            .explicit
            .then(|| explicit_recorded_prefix(marker, &mut carried))
            .transpose()
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why.to_string()))?;
        let names = carried
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        let closed = scope::start_sampled_prefix(Some(&slice), marker, &names, self.isolated)
            .map_err(|why| crate::guard::unavailable(&why))?;
        let Some((words, capture)) = self.trace_sample(env, deadline, closed.launch) else {
            return Ok(None);
        };
        let words = closed
            .argv
            .into_iter()
            .chain(restore.into_iter().flatten())
            .chain(words)
            .chain(self.wrap.iter().cloned())
            .chain(argv.iter().cloned())
            .collect();
        Ok(Some(ChildArgs {
            words,
            marker: marker.to_owned(),
            environment: scope::guard_env(&carried),
            capture,
        }))
    }

    fn trace_sample(
        &self,
        env: &[(String, String)],
        deadline: Option<Instant>,
        closed: fastgate_process::ClosedLaunch,
    ) -> Option<(Vec<String>, Capture)> {
        let mut state = lock(&self.recorder);
        let recorder = state.as_mut()?;
        recorder.environment(env.iter().map(|(name, _)| name.clone()));
        let trace = match recorder.begin_closed(deadline, closed) {
            Ok(trace) => trace?,
            Err(why) => {
                self.note(&format!("Narrow recorder unavailable: {why}"));
                return None;
            }
        };
        let mut words = trace.prefix();
        let mut environment = Command::new(fastgate_observe::TRACER);
        environment.envs(env.iter().map(|(name, value)| (name, value)));
        let held = match HeldLaunch::prepare(&mut words, &environment, self.isolated) {
            Ok(held) => held,
            Err(why) => {
                recorder.refuse(Unkeyable::IncompleteTrace);
                self.note(&format!(
                    "Narrow recorder could not hold its producer: {why}"
                ));
                return None;
            }
        };
        Some((
            words,
            Capture {
                trace: Some(trace),
                facts: None,
                narrow: true,
                held: Some(held),
            },
        ))
    }
}
