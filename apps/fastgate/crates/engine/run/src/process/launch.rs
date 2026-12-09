//! Compose and start one workload under the launcher’s guard.

use super::{Launcher, lock, owned, scope};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::{
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    time::Instant,
};

pub(super) struct ChildArgs {
    words: Vec<String>,
    pub(super) marker: std::path::PathBuf,
    environment: Vec<(String, String)>,
}

impl Launcher {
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
        if !self.isolated_environment
            && let Some(slice) = lock(&self.slice).as_ref()
        {
            env.push((fastgate_base::env::SLICE_ENV.to_owned(), slice.name.clone()));
        }
        if self.queue_controls_tmpdir() {
            env.retain(|(name, _)| !matches!(name.as_str(), "TMPDIR" | "FG_TEMP_CONTROL"));
        }
        env
    }

    fn queue_controls_tmpdir(&self) -> bool {
        self.work_check.is_some() && std::env::var_os("FG_TEMP_CONTROL").is_some()
    }

    /// The whole command line, the guard's marker, and the settings to start it with. Under a
    /// guard, the settings are carried past the guard's own programs, which run with fastgate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        argv: &[String],
        mut env: Vec<(String, String)>,
    ) -> fastgate_diag::Result<ChildArgs> {
        if self.isolated_environment && self.queue_controls_tmpdir() {
            let tmpdir = std::env::var("TMPDIR").map_err(|_| {
                Diagnostic::error(
                    &code::CANNOT_START,
                    "the queue's TMPDIR could not be carried",
                )
            })?;
            env.push(("TMPDIR".to_owned(), tmpdir));
        }
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self
            .file_markers
            .as_ref()
            .unwrap_or(&self.log_path)
            .with_extension(format!("guard{n}"));
        // A tool's generated names may contain hyphens. Pass these variables through env after
        // the guard instead of asking bash to export an invalid identifier.
        let mut unexported = Vec::new();
        env.retain(|(key, value)| {
            if self
                .unexported_env
                .iter()
                .any(|prefix| key.starts_with(prefix))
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
        let slice = lock(&self.slice);
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        let prefix = if self.isolated_environment {
            if !env.is_empty() {
                return Err(Diagnostic::error(
                    &code::CANNOT_START,
                    "the isolated command environment has an invalid variable name",
                )
                .boxed());
            }
            scope::start_isolated_prefix
        } else {
            scope::start_prefix
        };
        let mut words = prefix(slice.as_deref(), &marker, &names).map_err(|why| {
            if slice.is_some() {
                fastgate_exec::process::guard::unavailable(&why)
            } else {
                Diagnostic::error(&code::CANNOT_START, why).boxed()
            }
        })?;
        // Bash preserves non-shell Unix keys in the inherited environment. They cannot bind a
        // variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        if !unexported.is_empty() {
            words.push("/usr/bin/env".to_owned());
            words.extend(unexported);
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
            &mut cmd,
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
    Diagnostic::error(
        &code::CANNOT_START,
        format!("`{program}` could not be started: {e}"),
    )
    .boxed()
}
