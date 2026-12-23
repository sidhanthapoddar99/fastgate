//! The Linux homes: a target's systemd slice, where each producer starts in a scope of its own
//! behind the startup shell's checks, or with the guard off the process groups below this process,
//! which reaps their trees as their subreaper. Both place a producer with the startup shell: it
//! blocks on its gate, and leaves a marker just before the workload's exec.

use super::super::texts::{
    BAD_ISOLATED_NAME, SLICE_NOT_RETIRED, TREE_OUTLIVED_KILL, not_placed, start_fault,
};
use super::super::{Cpu, Exited, Gate, Placement, Producer, Sample, Sharing, Spec};
use super::{Composed, HomeOs, Settled};
use crate::isolation::group::{retire, tree, tree::pids};
use crate::isolation::systemd::members::members;
use crate::isolation::systemd::retire as slice_retire;
use crate::isolation::systemd::scope::{self, Slice};
use crate::isolation::{HoldEvidence, Unit, UnitCheck};
use crate::process::left::Waiting;
use crate::process::owned::{self, WorkPhase};
use crate::process::{Retire, guard, writes::Window};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod calls;
pub use calls::{cases_apart, slice_cpu};
#[cfg(test)]
mod tests;

pub(crate) struct LinuxHome {
    /// The target's slice; none when the guard is off and the run's groups hold its trees.
    slice: Option<Arc<Slice>>,
    grace: Duration,
    /// The checks that read each producer's units' kill evidence once they retired.
    checks: Mutex<Vec<UnitCheck>>,
    /// What the checks of units this home stopped itself said just before it stopped them.
    stopped: Mutex<Vec<String>>,
}

impl From<LinuxHome> for HomeOs {
    fn from(home: LinuxHome) -> Self {
        HomeOs::Linux(home)
    }
}

impl LinuxHome {
    pub(crate) fn new(slice: Option<Arc<Slice>>, grace: Duration) -> Self {
        Self {
            slice,
            grace,
            checks: Mutex::new(Vec::new()),
            stopped: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn target(
        run: &Unit,
        index: usize,
        part: Option<usize>,
        grace: Duration,
    ) -> Option<Self> {
        let slice = match part {
            Some(part) => run.part(index, part),
            None => run.target(index),
        };
        match (slice, run.kind()) {
            (Some(slice), _) => Some(Self::new(Some(Arc::new(slice)), grace)),
            (None, crate::capabilities::Kind::Group) => Some(Self::new(None, grace)),
            (None, _) => None,
        }
    }

    pub(super) fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        let slice = match &self.slice {
            Some(slice) => Some(Arc::new(slice.case(index, deadline)?)),
            None => None,
        };
        Ok(Self::new(slice, self.grace))
    }

    pub(super) fn placement(&self) -> Placement {
        Placement::Marker
    }

    pub(crate) fn locate(&self) -> Option<PathBuf> {
        self.slice
            .as_deref()
            .and_then(Slice::locate)
            .map(Path::to_path_buf)
    }

    pub(crate) fn compose(&self, spec: &Spec<'_>) -> fastgate_diag::Result<Composed> {
        let mut env = spec.env.clone();
        // A tool's generated names may contain hyphens. Pass these variables through env after
        // the guard instead of asking bash to export an invalid identifier.
        let mut unexported = Vec::new();
        env.retain(|(key, value)| {
            if spec.unexported.iter().any(|prefix| key.starts_with(prefix))
                && key.contains('-')
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                unexported.push(format!("{key}={value}"));
                false
            } else {
                true
            }
        });
        let slice = self.slice.as_deref();
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        if spec.isolated && !env.is_empty() {
            return Err(Diagnostic::error(&code::CANNOT_START, BAD_ISOLATED_NAME).boxed());
        }
        let environment = scope::Environment {
            isolated: spec.isolated,
            removed: spec.removed,
        };
        let mut words =
            scope::startup_prefix(slice, &spec.marker, &names, environment).map_err(|why| {
                match slice {
                    Some(_) => guard::unavailable(&why),
                    None => Diagnostic::error(&code::CANNOT_START, why).boxed(),
                }
            })?;
        // Bash preserves non-shell Unix keys in the inherited environment. They cannot bind a
        // variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        if !unexported.is_empty() {
            words.push("/usr/bin/env".to_owned());
            words.extend(unexported);
        }
        words.extend(spec.argv.iter().cloned());
        Ok(Composed {
            words,
            environment: env,
            removed: spec.removed.iter().map(|&name| name.to_owned()).collect(),
            isolated: spec.isolated,
            low: spec.low,
        })
    }

    /// The order of a start: the queue's preflight, the slice made ready, the spawn behind the
    /// gate, the scope pinned and its evidence held, the caller's charges, then under the launch
    /// lock the final handoff, which opens the gate.
    pub(crate) fn start_composed(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
        hold: Option<HoldEvidence>,
    ) -> fastgate_diag::Result<Producer> {
        let words = &composed.words;
        let mut cmd = Command::new(&words[0]);
        cmd.args(&words[1..]);
        if composed.isolated {
            scope::clear_isolated_command(&mut cmd, self.slice.is_some());
        }
        cmd.current_dir(cwd)
            .envs(composed.environment.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let Gate {
            deadline,
            check,
            placed,
        } = gate;
        let deadline = *deadline;
        if let Some(check) = check {
            check(WorkPhase::Preflight, deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| start_fault(&words[0], e);
        let started = owned::launch(
            &mut cmd,
            deadline,
            |pid| {
                self.hold_units(pid, deadline, hold)
                    .and_then(|()| placed(pid))
                    .map_err(not_placed)
            },
            |deadline, authorize| match check {
                Some(check) => check(WorkPhase::Handoff, deadline, authorize),
                None => authorize(),
            },
            fault,
        )?;
        Ok(Producer::opened(started))
    }

    /// Makes the producer's slice where it is missing, then starts its scope, which also sets it to
    /// end as a whole on an OOM kill, then pins it and its slice and holds each one's kill evidence
    /// through the enclosing unit's owner, while the startup shell is still gated.
    fn hold_units(
        &self,
        pid: u32,
        deadline: Option<Instant>,
        hold: Option<HoldEvidence>,
    ) -> std::io::Result<()> {
        let Some(slice) = self.slice.as_ref() else {
            return Ok(());
        };
        let began = Instant::now();
        let scope = slice.place(pid).map_err(std::io::Error::other)?;
        let deadline = deadline.map(|at| crate::process::drain::later(at, began.elapsed()));
        if let Some(hold) = hold {
            let parent = scope.parent().expect("verified producer slice");
            let units = [
                hold(parent, deadline, None),
                hold(&scope, deadline, Some((slice, pid))),
            ];
            for unit in units {
                lock(&self.checks).push(unit.map_err(std::io::Error::other)?);
            }
        }
        Ok(())
    }

    pub(super) fn kill(&self) -> Result<(), String> {
        if let Some(slice) = &self.slice {
            // A kill for memory that made the tree hang until its cap is counted by then.
            self.hold_answers();
            return if slice.kill() {
                Ok(())
            } else {
                Err(SLICE_NOT_RETIRED.to_owned())
            };
        }
        match tree::kill_all() {
            Ok(true) => Ok(()),
            Ok(false) => Err(TREE_OUTLIVED_KILL.to_owned()),
            Err(why) => Err(why),
        }
    }

    pub(crate) fn read_checks(&self) -> Vec<String> {
        let mut said = std::mem::take(&mut *lock(&self.stopped));
        said.extend(self.unread_checks());
        said
    }

    /// Reads the checks before this home stops its slice, because the manager removes a stopped
    /// slice with its counts.
    fn hold_answers(&self) {
        let said = self.unread_checks();
        lock(&self.stopped).extend(said);
    }

    fn unread_checks(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.checks))
            .into_iter()
            .filter_map(|check| check().err())
            .collect()
    }

    /// Reaps the leaders, then proves the tree retired. A slice is retired by its cgroup; a case
    /// that shares the enclosing tree with its siblings stops there, because its coordinator
    /// proves the whole tree once every case joined. Otherwise the subreaper's own children are
    /// shown gone too, because a wrapper may leave one outside its scope.
    pub(crate) fn settle(&self, exited: Vec<Exited>, sharing: Sharing, window: &Window) -> Settled {
        let mut faults = Vec::new();
        let mut reaped = true;
        let reap = |faults: &mut Vec<String>| {
            for leader in exited {
                if let Err(why) = crate::producer::reap(leader) {
                    reaped = false;
                    faults.push(why);
                }
            }
        };
        let began = Instant::now();
        let mut waiting = Waiting::new(self.grace);
        let separate_case = sharing == Sharing::SeparateCase && self.slice.is_some();
        let (mut retired, fault) = if let Some(slice) = self.slice.as_deref() {
            reap(&mut faults);
            let mut retire = |sweep: fn() -> Result<(), String>| {
                let sweep = || {
                    waiting.look(|| self.live());
                    sweep()
                };
                slice_retire::slice_reaping(slice, self.grace, sweep, || self.hold_answers())
            };
            let alone = (!separate_case)
                .then(|| window.if_exclusive(|| retire(|| tree::no_children().map(|_| ()))))
                .flatten();
            alone.unwrap_or_else(|| retire(|| Ok(())))
        } else {
            let mut reap = Some(reap);
            let mut early = Vec::new();
            let retirement = window.if_exclusive(|| {
                let release = || (reap.take().expect("reap once"))(&mut early);
                retire::tree(self.grace, release, |live| waiting.look(|| pids(live)))
            });
            faults.append(&mut early);
            if let Some(reap) = reap {
                reap(&mut faults);
            }
            retirement.unwrap_or((Retire::Unknown, None))
        };
        faults.extend(fault);
        let servers = (!separate_case && self.slice.is_some())
            .then(crate::process::capture::only_servers)
            .flatten();
        if !separate_case && servers.is_none() {
            if self.slice.is_some() && retired != Retire::Unknown {
                retired = window
                    .if_exclusive(|| {
                        let grace = self.grace.saturating_sub(began.elapsed());
                        self.retire_adopted((retired, grace), &mut faults, &mut waiting)
                    })
                    .unwrap_or(retired);
            }
            retired = confirm_reaped(retired, owned::children().is_empty());
        } else if let Some(clean) = servers {
            retired = confirm_reaped(retired, clean && reaped);
        } else {
            // A separate case's slice is gone, but a leader whose end was not read is no proof.
            retired = confirm_reaped(retired, reaped);
        }
        Settled {
            retire: retired,
            faults,
            reaped,
            left: waiting.over(retired),
        }
    }

    /// The processes that still run in the home.
    pub(super) fn live(&self) -> Vec<u32> {
        match &self.slice {
            Some(slice) => members(slice.dir()).into_iter().flatten().collect(),
            None => pids(&tree::leftovers().0),
        }
    }

    fn retire_adopted(
        &self,
        (retired, remaining_grace): (Retire, Duration),
        faults: &mut Vec<String>,
        waiting: &mut Waiting,
    ) -> Retire {
        if tree::no_children() == Ok(true) {
            return retired;
        }
        // A scoped launcher can leave a helper briefly outside its scope. Give it the
        // remaining retirement grace before treating it as a live leftover.
        let (remaining, fault) =
            retire::tree(remaining_grace, || {}, |live| waiting.look(|| pids(live)));
        faults.extend(fault);
        if remaining == Retire::Clean {
            retired
        } else {
            remaining
        }
    }

    pub(super) fn sample(&self) -> Sample {
        Sample {
            peak_bytes: self.slice.as_deref().and_then(Slice::peak_bytes),
            writes: self.locate(),
        }
    }

    pub(super) fn cpu(&self) -> Cpu {
        super::slice_cpu(self.slice.as_deref())
    }
}

/// A tree whose leaders were not all reaped is not shown retired.
fn confirm_reaped(retired: Retire, all_reaped: bool) -> Retire {
    if all_reaped { retired } else { Retire::Unknown }
}
