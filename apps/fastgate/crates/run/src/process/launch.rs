//! Composes and starts one workload under the launcher, with the recorder inside its guard.

use super::{
    Ended, Launcher, lock, owned,
    recording::{Capture, ChildArgs, Delegation},
    scope,
};
use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_observe::{Evidence, Recorder, Trace, Unkeyable};
use fastgate_process::sandbox::launch::writes::{self, QueryBinding, QueryRole, Root};
use std::{
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Mutex, atomic::Ordering},
    time::Instant,
};

// Gate and run coordinators consume these controls before the workload starts.
const LANDING_CONTROL_ENV: &[&str] = &[
    "CTL_MERGE",
    "FG_LANDING_QUEUE",
    "FG_LANDING_TIMINGS",
    "FG_LANDING_IDLE",
    "FG_LANDING_PRESUBMIT_BASE",
    "FG_LANDING_PRESUBMIT_ROOT",
];

pub(crate) enum WriteProfile {
    Prepare {
        declared: Vec<PathBuf>,
        producer: Option<QueryBinding>,
    },
    Reader(QueryBinding),
}

pub(super) struct WriteBoundary {
    profile: WriteProfile,
    roots: Vec<Root>,
    temporary: PathBuf,
    receipts: Folder,
    audit: Option<WriteAudit>,
}

struct WriteAudit {
    folder: Folder,
    name: String,
}

impl Launcher {
    pub(crate) fn has_sealed_writes(&self) -> bool {
        self.writes.is_some()
    }

    pub(crate) fn with_write_boundary(
        mut self,
        profile: WriteProfile,
        roots: Vec<Root>,
        temporary: PathBuf,
        receipts: &Folder,
        audit: bool,
    ) -> Self {
        let audit = audit.then(|| {
            lock(&self.charges).require_cgroup();
            let path = self.log_path.with_extension("strace");
            WriteAudit {
                folder: receipts.clone(),
                name: path
                    .file_name()
                    .expect("the step has a log name")
                    .to_string_lossy()
                    .into(),
            }
        });
        self.writes = Some(WriteBoundary {
            profile,
            roots,
            temporary,
            receipts: receipts.clone(),
            audit,
        });
        self
    }

    fn mount_receipt_name(&self) -> String {
        self.log_path
            .with_extension("mount-changed")
            .file_name()
            .expect("the step has a log name")
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn prepare_mount_changed(&self) -> Result<bool, String> {
        let Some(boundary) = &self.writes else {
            return Ok(false);
        };
        Ok(boundary
            .receipts
            .read(&self.mount_receipt_name())?
            .is_some())
    }

    pub(super) fn verify_reader_mounts(&self) {
        if !self
            .writes
            .as_ref()
            .is_some_and(|boundary| matches!(boundary.profile, WriteProfile::Reader(_)))
        {
            return;
        }
        let reason = match self.prepare_mount_changed() {
            Ok(false) => return,
            Ok(true) => "the reader mount tree changed during execution".to_owned(),
            Err(why) => format!("could not verify the reader's mount receipt: {why}"),
        };
        self.fault(Diagnostic::error(&code::INTERRUPTED, reason));
    }

    pub(super) fn retire_output_query(&self) {
        let Some(boundary) = &self.writes else {
            return;
        };
        let role = match &boundary.profile {
            WriteProfile::Prepare {
                producer: Some(_), ..
            } => QueryRole::Producer,
            WriteProfile::Reader(_) => QueryRole::Reader,
            WriteProfile::Prepare { producer: None, .. } => return,
        };
        if let Err(why) = writes::retire_output_query(
            boundary.receipts.path(),
            boundary.receipts.identity(),
            role,
        ) {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why.to_string()));
        }
    }

    fn write_prefix(
        &self,
        boundary: &WriteBoundary,
        deadline: Option<Instant>,
        env: &mut [(String, String)],
    ) -> std::io::Result<Vec<String>> {
        let cutoff = deadline
            .and_then(fastgate_process::deadline::MonotonicDeadline::from_instant)
            .ok_or_else(|| std::io::Error::other("the protected job has no startup deadline"))?;
        let path = boundary.receipts.path().to_owned();
        let identity = boundary.receipts.identity();
        let scoped = lock(&self.slice).is_some();
        match &boundary.profile {
            WriteProfile::Prepare { declared, producer } => writes::prepare_prefix(
                &boundary.roots,
                env,
                cutoff,
                (path, identity, self.mount_receipt_name()),
                declared,
                producer.as_ref().filter(|_| scoped),
            ),
            WriteProfile::Reader(binding) if scoped => writes::reader_prefix(
                &boundary.roots,
                env,
                cutoff,
                (path, identity, self.mount_receipt_name()),
                binding,
                &boundary.temporary,
            ),
            WriteProfile::Reader(_) => Err(std::io::Error::other(
                "the output reader requires a verified cgroup scope",
            )),
        }
    }

    pub(crate) fn with_explicit_environment(mut self) -> Self {
        self.isolated = true;
        self.explicit = true;
        self
    }

    pub(crate) fn with_recorder(
        mut self,
        recorder: Recorder,
        isolated: bool,
        narrow: bool,
    ) -> Self {
        lock(&self.charges).require_cgroup();
        self.recorder = Mutex::new(Some(recorder));
        self.isolated = isolated;
        self.narrow = narrow;
        self
    }

    pub(crate) fn observation(&self) -> Option<Evidence> {
        let mut evidence = lock(&self.recorder).take()?.finish();
        evidence.hide_private_paths(|path| self.redactor.contains_private_value(path));
        Some(evidence)
    }

    pub(super) fn begin_trace(
        &self,
        env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<Option<Trace>> {
        if let Some(audit) = self
            .writes
            .as_ref()
            .and_then(|boundary| boundary.audit.as_ref())
        {
            let result = audit.folder.new_file(&audit.name).and_then(|raw| {
                Trace::writes(self.root.clone(), deadline, raw).map_err(|why| why.to_string())
            });
            return Ok(match result {
                Ok(trace) => Some(trace),
                Err(why) => {
                    self.note(&format!("Prepare write tracing unavailable: {why}"));
                    None
                }
            });
        }
        if self.narrow {
            return Ok(None);
        }
        let mut state = lock(&self.recorder);
        let Some(recorder) = state.as_mut() else {
            return Ok(None);
        };
        recorder.environment(env.iter().map(|(name, _)| name.clone()));
        recorder.begin(deadline).map_err(|_| {
            Box::new(Diagnostic::error(
                &code::AUDIT_INCOMPLETE,
                "the input tracer availability probe timed out",
            ))
        })
    }

    /// Ends the trace. True only when the trace proves the command's own program never started.
    pub(super) fn stop_trace(&self, capture: Capture, ended: Option<&Ended>) -> bool {
        let Capture {
            trace,
            facts,
            narrow,
            scratch_changed,
            ..
        } = capture;
        if let Some(boundary) = &self.writes
            && let Some(audit) = &boundary.audit
        {
            if let Some(trace) = trace {
                self.stop_write_trace(audit, trace, ended);
            }
            return false;
        }
        let mut recorder = lock(&self.recorder);
        let (Some(trace), Some(recorder)) = (trace, recorder.as_mut()) else {
            return false;
        };
        match ended {
            Some(ended) if narrow => {
                if scratch_changed {
                    recorder.refuse(Unkeyable::UnsupportedOperation(
                        "the queue TMPDIR changed before launch".into(),
                    ));
                }
                recorder.ended_sampled(trace, ended.exit, ended.killed, facts.as_ref());
                false
            }
            Some(ended) => recorder.ended(trace, ended.exit, ended.killed),
            None => {
                recorder.refuse(Unkeyable::IncompleteTrace);
                false
            }
        }
    }

    /// Ends a prepare step's write trace: removes it when it is complete and saw no denial, and
    /// otherwise keeps it and notes why.
    fn stop_write_trace(&self, audit: &WriteAudit, trace: Trace, ended: Option<&Ended>) {
        let diagnostic = trace.finish_write_diagnostics(ended.and_then(|ended| ended.exit));
        match diagnostic {
            Ok(report) if report.complete && report.read_only_denials == 0 => {
                if let Err(why) = audit.folder.remove(&audit.name) {
                    self.note(&format!(
                        "Could not remove the diagnostic write trace: {why}"
                    ));
                }
            }
            result => {
                let path = audit.folder.path().join(&audit.name);
                self.note(&format!("Raw write trace: {}", path.display()));
                match result {
                    Ok(report) => {
                        self.note(&format!(
                            "Prepare trace recorded {} read-only write denials",
                            report.read_only_denials
                        ));
                        if !report.complete {
                            self.note("The prepare write trace is incomplete");
                        }
                    }
                    Err(why) => self.note(&format!("Prepare write tracing stopped: {why}")),
                }
            }
        }
    }

    /// The full command line, and with a slice, the marker its check leaves once the child is
    /// seen inside the guard, named for this one start.
    /// Every setting the command gets on top of fastgate's own environment: the target's, the
    /// runner's `extra`, and the slice's name.
    pub(super) fn child_env(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .chain(extra.iter().cloned())
            .collect();
        if !self.isolated
            && let Some(slice) = lock(&self.slice).as_ref()
        {
            env.push((scope::SLICE_ENV.to_owned(), slice.name.clone()));
        }
        if !self.explicit
            && self.work_check.is_some()
            && std::env::var_os("FG_TEMP_CONTROL").is_some()
        {
            env.retain(|(name, _)| !matches!(name.as_str(), "TMPDIR" | "FG_TEMP_CONTROL"));
        }
        if let Some(boundary) = &self.writes {
            env.retain(|(name, _)| name != "TMPDIR");
            env.push((
                "TMPDIR".into(),
                boundary.temporary.to_string_lossy().into_owned(),
            ));
        }
        env
    }

    /// The whole command line, the guard's marker, and the settings to start it with. Under a
    /// guard, the settings are carried past the guard's own programs, which run with fastgate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        argv: &[String],
        mut env: Vec<(String, String)>,
        deadline: Option<Instant>,
        delegation: Delegation,
    ) -> fastgate_diag::Result<ChildArgs> {
        if self.landing {
            env.retain(|(name, _)| !LANDING_CONTROL_ENV.contains(&name.as_str()));
        }
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self
            .file_markers
            .as_ref()
            .unwrap_or(&self.log_path)
            .with_extension(format!("guard{n}"));
        if let Some(mut args) = self.sampled_command(argv, &env, &marker, deadline)? {
            args.delegate(delegation)?;
            return Ok(args);
        }
        let trace = self.begin_trace(&env, deadline)?;
        let sealed = self
            .writes
            .as_ref()
            .map(|boundary| {
                self.write_prefix(boundary, deadline, &mut env)
                    .map_err(|why| {
                        Box::new(Diagnostic::error(&code::CANNOT_START, why.to_string()))
                    })
            })
            .transpose()?;
        let explicit = self
            .explicit
            .then(|| fastgate_process::sandbox::launch::explicit_prefix(&marker, &mut env))
            .transpose()
            .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why.to_string())))?;
        let slice = lock(&self.slice);
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        // The recorded startup also clears inherited descriptors before a sealed write.
        let prefix = if explicit.is_some() {
            scope::start_explicit_prefix(slice.as_deref(), &marker, &names)
        } else if trace.is_some() || sealed.is_some() {
            scope::start_recorded_prefix(slice.as_deref(), &marker, &names, self.isolated)
                .map(|closed| closed.argv)
        } else if self.isolated {
            scope::start_isolated_prefix(slice.as_deref(), &marker, &names)
        } else {
            scope::start_prefix(slice.as_deref(), &marker, &names)
        };
        let full = prefix.map_err(|why| {
            if slice.is_some() {
                crate::guard::unavailable(&why)
            } else {
                Box::new(Diagnostic::error(&code::CANNOT_START, why))
            }
        })?;
        // Bash preserves non-shell Unix keys in the inherited environment. They cannot bind a
        // variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        let mut args = ChildArgs {
            words: full,
            marker,
            environment: env,
            capture: Capture::ordinary(trace),
        };
        args.delegate(delegation)?;
        if let Some(trace) = &args.capture.trace {
            args.words.extend(trace.prefix());
        }
        args.words.extend(sealed.into_iter().flatten());
        args.words.extend(explicit.into_iter().flatten());
        args.words.extend(self.wrap.iter().cloned());
        args.words.extend(argv.iter().cloned());
        Ok(args)
    }

    pub(super) fn spawn(
        &self,
        args: &mut ChildArgs,
        deadline: Option<Instant>,
        delegation: Delegation,
    ) -> fastgate_diag::Result<Option<Child>> {
        let mut cmd = Command::new(&args.words[0]);
        cmd.args(&args.words[1..]);
        cmd.current_dir(&self.root)
            .envs(args.environment.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if self.landing {
            for name in LANDING_CONTROL_ENV {
                cmd.env_remove(name);
            }
        }
        if let Some(check) = &self.work_check {
            check(owned::WorkPhase::Preflight, deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| start_error(&args.words[0], e);
        if let Some(slice) = lock(&self.slice).as_ref() {
            slice
                .prepare(deadline)
                .map_err(|why| fault(&std::io::Error::other(why)))?;
        }
        let stable = args
            .capture
            .stable_temp
            .then_some(self.stable_temp.as_ref())
            .flatten();
        let unsafe_temp = std::cell::Cell::new(false);
        let launched = owned::launch_sampled(
            || cmd.spawn(),
            deadline,
            |pid| {
                if let Some(temp) = stable
                    && let Err(why) = temp.check_empty()
                {
                    unsafe_temp.set(true);
                    self.refuse_stable_temp(&why);
                    return Err(fault(&why));
                }
                self.hold_producer(pid, deadline, delegation)
                    .map_err(|e| fault(&e))
            },
            |authorize| match &self.work_check {
                Some(check) => check(owned::WorkPhase::Handoff, deadline, authorize),
                None => authorize(),
            },
            |pid| {
                if let Err(why) = args.capture.measure(pid, deadline) {
                    self.note(&format!(
                        "Narrow recorder could not measure its producer: {why}"
                    ));
                }
            },
            fault,
        );
        if unsafe_temp.get() && !owned::launches_blocked() {
            return Ok(None);
        }
        launched.map(Some)
    }

    fn hold_producer(
        &self,
        pid: u32,
        deadline: Option<Instant>,
        delegation: Delegation,
    ) -> std::io::Result<()> {
        use crate::machine::ScopeMemory;
        let slice = lock(&self.slice);
        if let (Some(hold), Some(slice)) = (self.hold_unit, slice.as_ref()) {
            let scope = slice
                .producer_scope(pid, deadline)
                .map_err(std::io::Error::other)?;
            let parent = scope.parent().expect("verified producer slice");
            let memory = match delegation {
                Delegation::Recorder => ScopeMemory::SeparateRecorder,
                _ => ScopeMemory::KillOnOom,
            };
            let units = [
                hold(parent, deadline, ScopeMemory::KillOnOom),
                hold(&scope, deadline, memory),
            ];
            for unit in units {
                lock(&self.unit_checks).push(unit.map_err(std::io::Error::other)?);
            }
        }
        lock(&self.charges).starting(slice.as_deref().and_then(scope::Slice::locate));
        Ok(())
    }

    /// Retires the target invocation, or the owned descendants of an unguarded run.
    pub(super) fn kill_tree(&self) {
        if let Some(slice) = lock(&self.slice).as_ref() {
            if !slice.kill() {
                self.fault(Diagnostic::error(
                    &code::INTERRUPTED,
                    "the target's systemd invocation could not be retired",
                ));
            }
            return;
        }
        match super::tree::kill_all() {
            Ok(true) => {}
            Ok(false) => self.fault(Diagnostic::error(
                &code::INTERRUPTED,
                "the process tree outlived the kill grace",
            )),
            Err(why) => self.fault(Diagnostic::error(&code::INTERRUPTED, why)),
        }
    }
}

fn start_error(program: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("`{program}` could not be started: {e}"),
    ))
}
