//! Composes and starts one workload under the launcher, with the recorder inside its guard.

use super::{Ended, Launcher, lock, owned, scope};
use crate::folder::Folder;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_observe::{Evidence, Recorder, Trace, Unkeyable};
use fast_gate_process::sandbox::launch::writes::{self, Root};
use std::{
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, atomic::Ordering},
    time::Instant,
};

type ChildArgs = (Vec<String>, PathBuf, Vec<(String, String)>);

pub(super) struct WriteBoundary {
    roots: Vec<Root>,
    temporary: PathBuf,
    audit: Option<WriteAudit>,
}

struct WriteAudit {
    folder: Folder,
    name: String,
}

impl Launcher {
    pub(crate) fn with_write_boundary(
        mut self,
        roots: Vec<Root>,
        temporary: PathBuf,
        audit: Option<&Folder>,
    ) -> Self {
        let audit = audit.map(|folder| {
            lock(&self.charges).require_cgroup();
            let path = self.log_path.with_extension("strace");
            WriteAudit {
                folder: folder.clone(),
                name: path
                    .file_name()
                    .expect("the step has a log name")
                    .to_string_lossy()
                    .into(),
            }
        });
        self.writes = Some(WriteBoundary {
            roots,
            temporary,
            audit,
        });
        self
    }

    pub(crate) fn with_recorder(mut self, recorder: Recorder, isolated: bool) -> Self {
        lock(&self.charges).require_cgroup();
        self.recorder = Mutex::new(Some(recorder));
        self.isolated = isolated;
        self
    }

    pub(crate) fn observation(&self) -> Option<Evidence> {
        let mut evidence = lock(&self.recorder).take()?.finish();
        evidence.hide_private_paths(|path| self.redactor.apply(path) != path);
        Some(evidence)
    }

    pub(super) fn begin_trace(
        &self,
        env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> fast_gate_diag::Result<Option<Trace>> {
        if let Some(audit) = self
            .writes
            .as_ref()
            .and_then(|boundary| boundary.audit.as_ref())
        {
            let raw = audit
                .folder
                .new_file(&audit.name)
                .map_err(|why| Diagnostic::error(&code::AUDIT_INCOMPLETE, why))?;
            return Trace::writes(self.root.clone(), deadline, raw)
                .map(Some)
                .map_err(|why| {
                    let _ = audit.folder.remove(&audit.name);
                    Box::new(Diagnostic::error(&code::AUDIT_INCOMPLETE, why.to_string()))
                });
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

    pub(super) fn stop_trace(&self, trace: Option<Trace>, ended: Option<&Ended>) {
        if let Some(boundary) = &self.writes
            && let Some(audit) = &boundary.audit
        {
            let started = trace.is_some();
            let why = match (trace, ended) {
                (Some(trace), Some(ended)) if !ended.killed => {
                    match trace.finish_writes(ended.exit) {
                        Ok(writes) => {
                            if let Some(path) = writes
                                .paths
                                .iter()
                                .find(|path| !within_write_roots(path, &boundary.roots))
                            {
                                Some(format!(
                                    "write outside the declared paths: `{}`",
                                    self.redact(&path.display().to_string())
                                ))
                            } else {
                                writes.changed_lookup().map(|path| {
                                    format!(
                                        "could not verify a write through changed path `{}`",
                                        self.redact(&path.display().to_string()),
                                    )
                                })
                            }
                        }
                        Err(why) => Some(why.to_string()),
                    }
                }
                _ => Some("the prepare write trace did not finish".into()),
            };
            if let Some(why) = why {
                if started {
                    let path = audit.folder.path().join(&audit.name);
                    self.note(&format!("Raw write trace: {}", path.display()));
                }
                self.fault(Diagnostic::error(&code::AUDIT_INCOMPLETE, why));
            } else if let Err(why) = audit.folder.remove(&audit.name) {
                self.fault(Diagnostic::error(&code::AUDIT_INCOMPLETE, why));
            }
            return;
        }
        if let (Some(trace), Some(recorder)) = (trace, lock(&self.recorder).as_mut()) {
            if let Some(ended) = ended {
                recorder.ended(trace, ended.exit, ended.killed);
            } else {
                recorder.refuse(Unkeyable::IncompleteTrace);
            }
        }
    }

    /// The full command line, and with a slice, the marker its check leaves once the child is
    /// seen inside the guard, named for this one start.
    /// Every setting the command gets on top of fast-gate's own environment: the target's, the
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
        if self.work_check.is_some() && std::env::var_os("FG_TEMP_CONTROL").is_some() {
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
    /// guard, the settings are carried past the guard's own programs, which run with fast-gate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        argv: &[String],
        mut env: Vec<(String, String)>,
        trace: Option<&Trace>,
    ) -> fast_gate_diag::Result<ChildArgs> {
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self.log_path.with_extension(format!("guard{n}"));
        let sealed = self
            .writes
            .as_ref()
            .map(|boundary| {
                writes::prefix(&boundary.roots, &mut env).map_err(|why| {
                    Box::new(Diagnostic::error(&code::CANNOT_START, why.to_string()))
                })
            })
            .transpose()?;
        let slice = lock(&self.slice);
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        // The recorded startup also clears inherited descriptors before a sealed write.
        let prefix = if trace.is_some() || sealed.is_some() {
            scope::start_recorded_prefix(slice.as_ref(), &marker, &names, self.isolated)
        } else if self.isolated {
            scope::start_isolated_prefix(slice.as_ref(), &marker, &names)
        } else {
            scope::start_prefix(slice.as_ref(), &marker, &names)
        };
        let mut full = prefix.map_err(|why| {
            if slice.is_some() {
                crate::guard::unavailable(&why)
            } else {
                Box::new(Diagnostic::error(&code::CANNOT_START, why))
            }
        })?;
        if let Some(trace) = trace {
            full.extend(trace.prefix());
        }
        full.extend(sealed.into_iter().flatten());
        full.extend(self.wrap.iter().cloned());
        full.extend(argv.iter().cloned());
        // bash -p preserves non-shell Unix keys in the inherited environment. They cannot
        // bind a variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        Ok((full, marker, env))
    }

    pub(super) fn spawn(
        &self,
        full: &[String],
        env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> fast_gate_diag::Result<Child> {
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        cmd.current_dir(&self.root)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(check) = &self.work_check {
            check(owned::WorkPhase::Preflight, deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| start_error(&full[0], e);
        if let Some(slice) = lock(&self.slice).as_ref() {
            slice
                .prepare(deadline)
                .map_err(|why| fault(&std::io::Error::other(why)))?;
        }
        owned::launch(
            || cmd.spawn(),
            deadline,
            |pid| self.hold_producer(pid, deadline).map_err(|e| fault(&e)),
            |authorize| match &self.work_check {
                Some(check) => check(owned::WorkPhase::Handoff, deadline, authorize),
                None => authorize(),
            },
            fault,
        )
    }

    fn hold_producer(&self, pid: u32, deadline: Option<Instant>) -> std::io::Result<()> {
        let slice = lock(&self.slice);
        if let (Some(hold), Some(slice)) = (self.hold_unit, slice.as_ref()) {
            let scope = slice
                .producer_scope(pid, deadline)
                .map_err(std::io::Error::other)?;
            let parent = scope.parent().expect("verified producer slice");
            let units = [hold(parent, deadline), hold(&scope, deadline)];
            for unit in units {
                lock(&self.unit_checks).push(unit.map_err(std::io::Error::other)?);
            }
        }
        lock(&self.charges).starting(slice.as_ref().and_then(scope::Slice::locate));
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

fn within_write_roots(path: &Path, roots: &[Root]) -> bool {
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
        || !roots.iter().any(|root| root.names(path))
    {
        return false;
    }
    // Check existing ancestors without accepting a symlink, even if the final entry is gone.
    for level in path.ancestors() {
        match std::fs::symlink_metadata(level) {
            Ok(metadata) if metadata.is_symlink() => return false,
            Ok(_) => {}
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}
