//! The tree recorder and held launch sample for one streaming producer.

use super::{Launcher, lock, scope, stable_temp::StableTemp};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_observe::{Trace, Unkeyable};
use fastgate_process::process::capture::{HeldLaunch, RecordedLaunchFacts};
use fastgate_process::sandbox::launch::explicit_recorded_prefix;
use fastgate_queue::launch::FreshTemp;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

pub(super) struct ChildArgs {
    pub(super) words: Vec<String>,
    pub(super) marker: PathBuf,
    pub(super) environment: Vec<(String, String)>,
    pub(super) capture: Capture,
}

#[derive(Clone, Copy)]
pub(super) enum Delegation {
    None,
    Cases,
    Recorder,
}

impl ChildArgs {
    pub(super) fn delegate(&mut self, delegation: Delegation) -> fastgate_diag::Result<()> {
        if !matches!(delegation, Delegation::None) {
            let end = self
                .words
                .iter()
                .position(|arg| arg == "--")
                .ok_or_else(|| crate::guard::unavailable("delegation requires a target scope"))?;
            if matches!(delegation, Delegation::Recorder) {
                let policy = self.words[..end]
                    .iter_mut()
                    .find(|arg| *arg == "OOMPolicy=kill")
                    .ok_or_else(|| {
                        crate::guard::unavailable("recording requires a target OOM policy")
                    })?;
                // Systemd observes the scope's whole subtree. The native scheduler checks
                // the separate verdict domain, and the admitted job keeps its original caps.
                *policy = "OOMPolicy=continue".into();
            }
            self.words.insert(end, "--property=Delegate=memory".into());
        }
        Ok(())
    }
}

pub(super) struct Capture {
    pub(super) trace: Option<Trace>,
    pub(super) facts: Option<RecordedLaunchFacts>,
    pub(super) narrow: bool,
    pub(super) scratch_changed: bool,
    pub(super) stable_temp: bool,
    scratch: Option<FreshTemp>,
    held: Option<HeldLaunch>,
}

impl Capture {
    pub(super) fn ordinary(trace: Option<Trace>) -> Self {
        Self {
            trace,
            facts: None,
            narrow: false,
            scratch_changed: false,
            stable_temp: false,
            scratch: None,
            held: None,
        }
    }

    pub(super) fn measure(&mut self, pid: u32, deadline: Option<Instant>) -> io::Result<()> {
        if let Some(held) = self.held.take() {
            self.scratch_changed = self
                .scratch
                .as_ref()
                .is_some_and(|dir| dir.check_empty().is_err());
            let until = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(1));
            self.facts = Some(held.measure(pid, until)?);
        }
        Ok(())
    }
}

impl Launcher {
    pub(crate) fn with_recorder_budget(
        mut self,
        share: &dyn crate::machine::Share,
        target: &str,
    ) -> Self {
        if self.records_rust_cases() {
            self.rust_recorder_budget = share.recorder_budget(target);
        }
        self
    }

    pub(crate) fn recorder_memory_cap(&self) -> Option<u64> {
        self.rust_recorder_budget.as_ref()?.requested_cap()
    }

    pub(crate) fn remember_recorder_peak(&self, peak: fastgate_queue::history::RecorderPeak) {
        if let Some(budget) = &self.rust_recorder_budget {
            let _ = budget.record(peak);
        }
    }

    pub(crate) fn records_questions(&self) -> bool {
        self.narrow
    }

    pub(crate) fn verified_report(&self, path: &Path) {
        if self
            .redactor
            .contains_private_value(&path.to_string_lossy())
            || fastgate_observe::forbidden(path)
        {
            self.refuse_observation(Unkeyable::ForbiddenPath);
        } else if let Some(recorder) = lock(&self.recorder).as_mut() {
            recorder.verified_report(path);
        }
    }

    pub(super) fn refuse_observation(&self, why: Unkeyable) {
        if let Some(recorder) = lock(&self.recorder).as_mut() {
            recorder.refuse(why);
        }
    }

    pub(crate) fn with_stable_temp(mut self, home: &Path, checkout: &Path, target: &str) -> Self {
        if !self.narrow
            || self.lease_slice.is_none()
            || self.isolated
            || self.env.contains_key("TMPDIR")
            || self.env.contains_key("FG_TEMP_CONTROL")
        {
            return self;
        }
        match StableTemp::claim(home, checkout, target) {
            Ok(temp) if temp.path().to_str().is_some() => self.stable_temp = Some(temp),
            Ok(_) => self.refuse_stable_temp(&io::Error::other("the path is not UTF-8")),
            Err(why) => self.refuse_stable_temp(&why),
        }
        self
    }

    pub(super) fn refuse_stable_temp(&self, why: &io::Error) {
        self.avoid_stable_temp.store(true, Ordering::Relaxed);
        let reason = format!("stable TMPDIR could not be verified: {why}");
        self.note(&reason);
        self.refuse_observation(Unkeyable::UnsupportedOperation(reason));
    }

    fn stable_environment(&self, env: &[(String, String)]) -> Option<&StableTemp> {
        let temp = self.stable_temp.as_ref()?;
        if self.avoid_stable_temp.load(Ordering::Relaxed)
            || env
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "TMPDIR" | "FG_TEMP_CONTROL"))
        {
            return None;
        }
        if let Err(why) = temp.check_empty() {
            self.refuse_stable_temp(&why);
            return None;
        }
        Some(temp)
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
        let stable = self.stable_environment(env);
        let mut carried = env.to_vec();
        if let Some(temp) = stable {
            carried.push(("TMPDIR".into(), temp.path().to_string_lossy().into_owned()));
        }
        let restore = self
            .explicit
            .then(|| explicit_recorded_prefix(marker, &mut carried))
            .transpose()
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why.to_string()))?;
        let names = carried
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        let removed: &[&str] = if stable.is_some() {
            &["FG_TEMP_CONTROL"]
        } else {
            &[]
        };
        let closed =
            scope::start_sampled_prefix(Some(&slice), marker, &names, self.isolated, removed)
                .map_err(|why| crate::guard::unavailable(&why))?;
        let sampled_env = if stable.is_some() {
            carried.as_slice()
        } else {
            env
        };
        let Some((words, capture)) =
            self.trace_sample(sampled_env, deadline, closed.launch, stable)
        else {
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
        stable: Option<&StableTemp>,
    ) -> Option<(Vec<String>, Capture)> {
        let mut state = lock(&self.recorder);
        let recorder = state.as_mut()?;
        recorder.environment(env.iter().map(|(name, _)| name.clone()));
        let scratch = stable.is_none().then(|| self.fresh_scratch(env)).flatten();
        let traced = if let Some(temp) = stable {
            recorder.begin_closed_in_stable(
                deadline,
                closed,
                temp.path().to_owned(),
                temp.root_identity(),
            )
        } else {
            let private_path = scratch.as_ref().map(|dir| dir.path().to_owned());
            recorder.begin_closed_in(deadline, closed, private_path)
        };
        let trace = match traced {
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
                scratch_changed: false,
                stable_temp: stable.is_some(),
                scratch,
                held: Some(held),
            },
        ))
    }

    fn fresh_scratch(&self, env: &[(String, String)]) -> Option<FreshTemp> {
        let lease_slice = self.lease_slice.as_deref()?;
        if self.isolated
            || self.env.contains_key("TMPDIR")
            || self.env.contains_key("FG_TEMP_CONTROL")
            || env
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "TMPDIR" | "FG_TEMP_CONTROL"))
        {
            return None;
        }
        let temp = std::env::var_os("TMPDIR")?;
        FreshTemp::claim(lease_slice, &temp).ok()
    }
}
