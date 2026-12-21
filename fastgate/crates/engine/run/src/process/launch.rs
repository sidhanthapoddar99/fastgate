//! Compose and start one workload under the launcher’s guard.

use super::Launcher;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::producer::{ComposeFault, Composed, Gate, Producer, Spec, yielding};
use std::{sync::atomic::Ordering, time::Instant};

pub(super) struct ChildArgs {
    pub(super) raw_argv: Vec<String>,
    /// The command yields the CPU to the run's others.
    pub(super) low: bool,
    pub(super) words: Vec<String>,
    pub(super) marker: std::path::PathBuf,
    pub(super) environment: Vec<(String, String)>,
    /// The inherited variables the child must not see.
    pub(super) removed: Vec<String>,
}

impl Launcher {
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
            && let Some(name) = self.home.slice_name()
        {
            env.push((fastgate_base::env::SLICE_ENV.to_owned(), name.to_owned()));
        }
        if self.queue_controls_tmpdir() {
            env.retain(|(name, _)| {
                !matches!(
                    name.as_str(),
                    "TMPDIR" | fastgate_base::env::TEMP_CONTROL_ENV
                )
            });
        }
        env
    }

    /// The settings of one launch on top of fastgate's own, with those of its database `copy`, and
    /// the inherited names it must not see: the launcher's own, and the copy's, which lead to
    /// another database. The copy's secrets are hidden from then on, as the run's own are, because
    /// the launch may print them.
    pub(super) fn bound_env<'c>(
        &'c self,
        extra: &[(String, String)],
        copy: Option<&'c crate::database::Copy>,
    ) -> (Vec<(String, String)>, Vec<&'c str>) {
        let copy = copy.or(self.connections.as_ref());
        let mut extra = extra.to_vec();
        extra.extend(self.exports.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Some(copy) = copy {
            // What the runner adds of its own, such as Cargo's `[env]`, is judged by the rule the
            // broker judged the inherited variables by, and the copy's own settings come last.
            extra.retain(|(name, value)| !fastgate_base::env::leads_to_database(name, value));
            self.hide(&copy.set);
            extra.extend(copy.set.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let own: &[String] = copy.map_or(&[], |copy| &copy.removed);
        let bound = |(name, value): &(String, String)| {
            copy.is_some_and(|copy| copy.set.get(name) == Some(value))
        };
        let mut env = self.child_env(&extra);
        env.retain(|set| !own.contains(&set.0) || bound(set));
        let own = own.iter().map(String::as_str);
        (env, self.removed_env.iter().copied().chain(own).collect())
    }

    pub(super) fn queue_controls_tmpdir(&self) -> bool {
        self.work_check.is_some() && super::metered_tmpdir()
    }

    /// The whole command line, the guard's marker, and the settings to start it with. Under a
    /// guard, the settings are carried past the guard's own programs, which run with fastgate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        argv: &[String],
        mut env: Vec<(String, String)>,
        removed: &[&str],
        low: bool,
    ) -> fastgate_diag::Result<ChildArgs> {
        if self.isolated_environment && self.queue_controls_tmpdir() {
            let tmpdir = std::env::var("TMPDIR")
                .map_err(|_| Diagnostic::error(&code::CANNOT_START, super::texts::NO_TMPDIR))?;
            env.push(("TMPDIR".to_owned(), tmpdir));
        }
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self
            .file_markers
            .as_ref()
            .unwrap_or(&self.log_path)
            .with_extension(format!("guard{n}"));
        let first = if low { yielding() } else { Vec::new() };
        let argv: Vec<String> = first
            .iter()
            .chain(&self.wrap)
            .chain(argv)
            .cloned()
            .collect();
        let spec = Spec {
            argv: &argv,
            env,
            unexported: &self.unexported_env,
            removed,
            isolated: self.isolated_environment,
            low,
            cwd: &self.root,
            marker,
        };
        let composed = self.home.compose(&spec).map_err(|fault| match fault {
            ComposeFault::InvalidIsolatedName => {
                Diagnostic::error(&code::CANNOT_START, super::texts::BAD_ISOLATED_NAME).boxed()
            }
            ComposeFault::Prefix(why) if self.home.scoped() => {
                fastgate_exec::process::guard::unavailable(&why)
            }
            ComposeFault::Prefix(why) => Diagnostic::error(&code::CANNOT_START, why).boxed(),
        })?;
        let marker = spec.marker;
        Ok(ChildArgs {
            raw_argv: argv,
            low,
            words: composed.words,
            marker,
            environment: composed.environment,
            removed: removed.iter().map(|&name| name.to_owned()).collect(),
        })
    }

    /// Starts the composed producer in the launcher's home. The home runs the queue's checks
    /// around the gate; the launcher charges the producer's writes from the moment it is placed.
    pub(super) fn spawn(
        &self,
        args: &ChildArgs,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<Producer> {
        fastgate_base::trace::observe_words(&args.raw_argv);
        let composed = Composed {
            words: args.words.clone(),
            environment: args.environment.clone(),
            removed: args.removed.clone(),
            isolated: self.isolated_environment,
            low: args.low,
        };
        let mut placed = |_pid: u32| {
            lock(&self.charges).starting(self.home.locate().as_deref());
            Ok(())
        };
        let mut gate = Gate {
            deadline,
            check: self.work_check.as_deref(),
            placed: &mut placed,
        };
        self.home
            .start_composed(&composed, &self.root, &mut gate, self.hold_unit)
    }

    /// Retires the target invocation, or the owned descendants of an unguarded run. A target that
    /// `goes_on` keeps its invocation.
    pub(super) fn kill_tree(&self, goes_on: bool) {
        let killed = match goes_on {
            true => self.home.empty(),
            false => self.home.kill(),
        };
        if let Err(why) = killed {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
    }
}
