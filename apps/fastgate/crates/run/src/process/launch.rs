//! Compose and start one workload under the launcher’s guard.

use super::{Launcher, lock, owned, scope};
use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_process::sandbox::launch::writes::{self, Root};
use std::{
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    time::Instant,
};

pub(super) struct ChildArgs {
    words: Vec<String>,
    pub(super) marker: PathBuf,
    environment: Vec<(String, String)>,
}

pub(super) struct WriteBoundary {
    declared: Vec<PathBuf>,
    roots: Vec<Root>,
    temporary: PathBuf,
    receipts: Folder,
}

impl Launcher {
    pub(crate) fn has_sealed_writes(&self) -> bool {
        self.writes.is_some()
    }

    pub(crate) fn with_write_boundary(
        mut self,
        declared: Vec<PathBuf>,
        roots: Vec<Root>,
        temporary: PathBuf,
        receipts: &Folder,
    ) -> Self {
        self.writes = Some(WriteBoundary {
            declared,
            roots,
            temporary,
            receipts: receipts.clone(),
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
        writes::prepare_prefix(
            &boundary.roots,
            env,
            cutoff,
            (path, identity, self.mount_receipt_name()),
            &boundary.declared,
            None,
        )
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
        if let Some(slice) = lock(&self.slice).as_ref() {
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
    /// guard, the settings are carried past the guard's own programs, which run with fastgate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        argv: &[String],
        mut env: Vec<(String, String)>,
        deadline: Option<Instant>,
        delegated: bool,
    ) -> fastgate_diag::Result<ChildArgs> {
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self
            .file_markers
            .as_ref()
            .unwrap_or(&self.log_path)
            .with_extension(format!("guard{n}"));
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
        // Package binary names may contain hyphens. Pass these Cargo-generated paths
        // through env after the guard instead of asking bash to export an invalid identifier.
        let mut cargo_binaries = Vec::new();
        env.retain(|(key, value)| {
            if key.starts_with("CARGO_BIN_EXE_")
                && key.contains('-')
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                cargo_binaries.push(format!("{key}={value}"));
                false
            } else {
                true
            }
        });
        let slice = lock(&self.slice);
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        let prefix = if sealed.is_some() {
            scope::start_sealed_prefix(slice.as_deref(), &marker, &names, false)
        } else {
            scope::start_prefix(slice.as_deref(), &marker, &names)
        };
        let mut words = prefix.map_err(|why| {
            if slice.is_some() {
                crate::guard::unavailable(&why)
            } else {
                Box::new(Diagnostic::error(&code::CANNOT_START, why))
            }
        })?;
        // Bash preserves non-shell Unix keys in the inherited environment. They cannot bind a
        // variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        if delegated {
            let end = words
                .iter()
                .position(|arg| arg == "--")
                .ok_or_else(|| crate::guard::unavailable("delegation requires a target scope"))?;
            words.insert(end, "--property=Delegate=memory".into());
        }
        words.extend(sealed.into_iter().flatten());
        if !cargo_binaries.is_empty() {
            words.push("/usr/bin/env".to_owned());
            words.extend(cargo_binaries);
        }
        words.extend(self.wrap.iter().cloned());
        words.extend(argv.iter().cloned());
        Ok(ChildArgs {
            words,
            marker,
            environment: env,
        })
    }

    pub(super) fn spawn(
        &self,
        args: &ChildArgs,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<Child> {
        let mut cmd = Command::new(&args.words[0]);
        cmd.args(&args.words[1..]);
        cmd.current_dir(&self.root)
            .envs(args.environment.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(check) = &self.work_check {
            check(owned::WorkPhase::Preflight, deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| start_error(&args.words[0], e);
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
        use crate::machine::ScopeMemory;
        let slice = lock(&self.slice);
        if let (Some(hold), Some(slice)) = (self.hold_unit, slice.as_ref()) {
            let scope = slice
                .producer_scope(pid, deadline)
                .map_err(std::io::Error::other)?;
            let parent = scope.parent().expect("verified producer slice");
            let units = [
                hold(parent, deadline, ScopeMemory::KillOnOom),
                hold(&scope, deadline, ScopeMemory::KillOnOom),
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
