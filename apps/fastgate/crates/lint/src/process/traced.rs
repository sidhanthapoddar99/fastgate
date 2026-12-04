//! A child started closed behind the narrow tracer, its log added to its unit's record.
//!
//! A retry needs positive evidence that the tool did not run. A failed exec in the private
//! trace or a known tracer startup refusal corroborated by an empty stream provides that proof.

mod descriptors;
mod sanitizer;
mod startup;

use super::recording::{Child, Cost, Recording, Target};
use super::{Capture, ClosedOutput};
use fastgate_observe::{CargoBookkeeping, Trace, Unkeyable};
use fastgate_process::ClosedLaunch;
use fastgate_process::process::capture::{DiagnosticBudget, Failed, Output, RecordedLaunchFacts};
use startup::Failure;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long the tracer's stream may take to drain once its child has ended. The stream is read
/// while the child runs, so only its tail is left by then.
const FINISH: Duration = Duration::from_secs(5);

/// Where Cargo keeps its build: a child that names one may rewrite what an earlier run left there.
const BUILD_DIRECTORIES: [&str; 2] = ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"];

pub(super) fn run(
    capture: &Capture<'_>,
    recording: &Recording,
    target: Target<'_>,
) -> Result<Output, Failed> {
    let attempt = Attempt {
        capture,
        recording,
        target,
        started: Instant::now(),
    };
    if let Some(why) = recording.unavailable() {
        return attempt.unrecorded(why.to_owned());
    }
    if sanitizer::requested(capture.command) {
        return attempt.unrecorded("ASan or LSan cannot run under the narrow recorder".into());
    }
    if recording.preserve_inheritance()
        && let Some(why) = descriptors::refusal()
    {
        return attempt.unrecorded(why);
    }
    if recording.cargo_scripts()
        && capture
            .cargo
            .is_some_and(|cargo| cargo.workspace.is_some() && cargo.script_temp.is_none())
    {
        return attempt.unrecorded(
            "could not claim the private Cargo build-script temporary directory".into(),
        );
    }
    let before = if capture.cargo.is_some_and(|cargo| cargo.workspace.is_some()) {
        recording.take_cargo_before(target.unit)
    } else {
        super::recording::CargoBefore::default()
    };
    match Places::of(capture.command, target.root, capture.cargo, before) {
        Ok(places) => attempt.traced(&places),
        Err(why) => attempt.unrecorded(why),
    }
}

/// One child's run under the recorder, from its launch.
struct Attempt<'a> {
    capture: &'a Capture<'a>,
    recording: &'a Recording,
    target: Target<'a>,
    started: Instant,
}

impl Attempt<'_> {
    /// Starts the child closed behind a trace placed at `places`.
    fn traced(&self, places: &Places) -> Result<Output, Failed> {
        let budget = self.capture.bytes().diagnostic_attempt();
        let mut trace = None;
        let mut fault = None;
        let output = {
            let mut recorder = |launch: ClosedLaunch| match places.trace(launch) {
                Ok(started) => {
                    let words = started.prefix();
                    trace = Some(started);
                    Ok(words)
                }
                Err(why) => {
                    let why = format!("the tracer could not start: {why}");
                    fault = Some(why.clone());
                    Err(why)
                }
            };
            self.capture.closed(
                &mut recorder,
                budget.capture(),
                self.recording.preserve_inheritance(),
            )
        };
        match fault {
            Some(why) => {
                let _ = budget.discard();
                self.unrecorded(why)
            }
            None => self.settle(trace, output, budget),
        }
    }

    /// What the closed capture gave, with the child's log, or the reason for none, noted.
    fn settle(
        &self,
        trace: Option<Trace>,
        captured: ClosedOutput,
        budget: DiagnosticBudget,
    ) -> Result<Output, Failed> {
        match (trace, captured.output) {
            (Some(trace), Ok(output)) => self.finished(trace, output, budget, captured.facts),
            (None, output) => {
                self.refused("the closed launch asked the recorder for no trace", None);
                budget.commit()?;
                output
            }
            (Some(_), Err(failed)) => {
                self.refused("the child did not complete, so its trace has no end", None);
                budget.commit()?;
                Err(failed)
            }
        }
    }

    /// Reads the log of a child that completed, or the reason it gives none.
    fn finished(
        &self,
        trace: Trace,
        output: Output,
        budget: DiagnosticBudget,
        facts: Option<RecordedLaunchFacts>,
    ) -> Result<Output, Failed> {
        let ended = Instant::now();
        let sink = trace.output_name();
        let (log, start) = trace.finish_narrow_with_start(output.code, ended + FINISH);
        let budget = match Failure::from_output(&output, start, &sink) {
            Some(failure) => match budget.discard() {
                Ok(()) => return self.startup_failure(failure, ended),
                Err(budget) => budget,
            },
            None => budget,
        };
        if let Err(failed) = budget.commit() {
            self.refused(
                "the child's report exceeded the combined byte limit",
                Some(ended),
            );
            return Err(failed);
        }
        let child = match log.and_then(|mut log| {
            if let Some(temp) = self.capture.cargo.and_then(|cargo| cargo.script_temp) {
                temp.check_identity().map_err(|_| {
                    Unkeyable::UnsupportedOperation(
                        "the build-script temporary directory changed identity".into(),
                    )
                })?;
            }
            log.verify_access_context(facts.as_ref().map(RecordedLaunchFacts::identity))?;
            if let Some(facts) = facts {
                log.bind_recorded_launch(facts.cgroup(), facts.digest(), Some(facts.helper_pid()));
                log = log.with_no_controlling_terminal(facts.no_controlling_terminal());
            }
            Ok(log)
        }) {
            Ok(log) => Child::Recorded(Box::new(log)),
            Err(why) => Child::Refused(reason(&why)),
        };
        let cost = Cost::of(self.started, Some(ended));
        self.recording.add(self.target, child, cost);
        Ok(output)
    }

    fn startup_failure(&self, failure: Failure, ended: Instant) -> Result<Output, Failed> {
        match failure {
            Failure::Fallback(why) => self.fallback(why, Some(ended)),
            Failure::Missing(why) => {
                let cost = Cost::of(self.started, Some(ended));
                self.recording
                    .add(self.target, Child::NotRecorded(why), cost);
                Err(Failed::Start("could not start the launcher".into()))
            }
        }
    }

    fn refused(&self, why: &str, ended: Option<Instant>) {
        let cost = Cost::of(self.started, ended);
        self.recording
            .add(self.target, Child::Refused(why.to_owned()), cost);
    }

    /// Runs the child as it would run without the recorder, and notes why it was not recorded.
    fn unrecorded(&self, why: String) -> Result<Output, Failed> {
        self.fallback(why, None)
    }

    fn fallback(&self, why: String, ended: Option<Instant>) -> Result<Output, Failed> {
        let finish = ended.map_or(Duration::ZERO, |ended| ended.elapsed());
        let output = if ended.is_some() {
            let limit = self.capture.limit.saturating_sub(self.started.elapsed());
            if limit.is_zero() {
                Err(Failed::Timeout(self.capture.limit))
            } else {
                self.capture.plain_with_limit(limit)
            }
        } else {
            self.capture.plain()
        };
        let cost = Cost {
            finish,
            ..Cost::of(self.started, None)
        };
        self.recording
            .add(self.target, Child::NotRecorded(why), cost);
        output
    }
}

/// A refusal in words, such as `incomplete trace` or `unsupported operation: ioctl`.
fn reason(why: &Unkeyable) -> String {
    let words = |name: &str| name.replace('-', " ");
    match serde_json::to_value(why) {
        Ok(serde_json::Value::String(name)) => words(&name),
        Ok(serde_json::Value::Object(fields)) => match fields.into_iter().next() {
            Some((name, serde_json::Value::String(detail))) => {
                format!("{}: {detail}", words(&name))
            }
            Some((name, detail)) => format!("{}: {detail}", words(&name)),
            None => format!("{why:?}"),
        },
        _ => format!("{why:?}"),
    }
}

/// Where a child's trace is placed, by real paths: the checkout, the directory the child starts
/// in, and Cargo's build directory when the child names one.
struct Places<'a> {
    root: PathBuf,
    cwd: PathBuf,
    scratch: Vec<PathBuf>,
    cargo: Option<CargoBookkeeping>,
    script_temp: Option<&'a fastgate_process::stable_temp::StableTemp>,
}

impl<'a> Places<'a> {
    fn of(
        command: &Command,
        root: &Path,
        cargo: Option<super::CargoLaunch<'a>>,
        before: super::recording::CargoBefore,
    ) -> Result<Self, String> {
        let real = |path: &Path, what: &str| {
            path.canonicalize()
                .map_err(|why| format!("could not resolve {what}: {why}"))
        };
        let mut scratch = Vec::new();
        for (name, value) in command.get_envs() {
            if let Some(value) = value
                && BUILD_DIRECTORIES
                    .iter()
                    .any(|known| name == OsStr::new(known))
            {
                let directory = real(Path::new(value), "Cargo's build directory")?;
                if !scratch.contains(&directory) {
                    scratch.push(directory);
                }
            }
        }
        let cwd = real(
            command.get_current_dir().unwrap_or(Path::new(".")),
            "the child's directory",
        )?;
        let script_temp = cargo.and_then(|launch| launch.script_temp);
        let cargo = cargo.and_then(|launch| {
            cargo_bookkeeping(command, &cwd).map(|proof| {
                let proof = proof.with_filesystem_paths(launch.workspace, &scratch);
                if launch.workspace.is_none() {
                    return proof;
                }
                cargo_check(proof, launch, before, script_temp.and(scratch.first()))
            })
        });
        if script_temp.is_some() && cargo.is_none() {
            return Err("could not bind the pinned Cargo build-script launch".into());
        }
        Ok(Self {
            root: real(root, "the checkout")?,
            cargo,
            cwd,
            scratch,
            script_temp,
        })
    }

    fn trace(&self, launch: ClosedLaunch) -> io::Result<Trace> {
        if let Some(temp) = self.script_temp {
            let cargo = self
                .cargo
                .clone()
                .ok_or_else(|| io::Error::other("Cargo launch was not bound"))?;
            return Trace::narrow_with_cargo_temp(
                self.root.clone(),
                self.cwd.clone(),
                self.scratch.clone(),
                cargo,
                launch,
                temp,
            );
        }
        Trace::narrow_with_cargo(
            self.root.clone(),
            self.cwd.clone(),
            self.scratch.clone(),
            self.cargo.clone(),
            launch,
        )
    }
}

fn cargo_check(
    proof: CargoBookkeeping,
    launch: super::CargoLaunch<'_>,
    before: super::recording::CargoBefore,
    script_target: Option<&PathBuf>,
) -> CargoBookkeeping {
    // Native Clippy uses Cargo's default profile and disallows overrides.
    let proof = proof
        .with_build_lock_profile(Some("debug"))
        .with_cold_build_mount(launch.cold_mount)
        .with_fingerprint_before(before.files);
    let proof = match before.target {
        Some((path, identity)) => proof.with_trusted_cargo_target(path, identity),
        None => proof,
    };
    if let Some(target) = script_target {
        return proof.with_script_target(target);
    }
    proof
}

fn cargo_bookkeeping(command: &Command, cwd: &Path) -> Option<CargoBookkeeping> {
    let env = |key: &str| -> Option<OsString> {
        command
            .get_envs()
            .find(|(name, _)| *name == OsStr::new(key))
            .map(|(_, value)| value.map(OsStr::to_owned))
            .unwrap_or_else(|| std::env::var_os(key))
    };
    if ["LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH"]
        .into_iter()
        .any(|key| env(key).is_some_and(|value| !value.is_empty()))
    {
        return None;
    }
    let home = fastgate_process::cargo::home(cwd, env("CARGO_HOME"), env("HOME"))?;
    CargoBookkeeping::capture(home, command.get_program().into()).ok()
}

#[cfg(test)]
mod tests;
