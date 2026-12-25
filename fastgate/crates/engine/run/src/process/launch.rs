//! Compose and start one workload under the launcher’s guard.

use super::{Copy, Launcher, Opening};
use crate::requested::Given;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::producer::{Composed, Gate, Producer, Spec, yielding};
use std::collections::BTreeMap;
use std::path::Path;
use std::{sync::atomic::Ordering, time::Instant};

/// One command line, ready to start.
pub(super) struct ChildArgs {
    /// The wrap words, then the runner's argv, as the trace counts them.
    raw_argv: Vec<String>,
    pub(super) marker: std::path::PathBuf,
    pub(super) composed: Composed,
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

    /// The settings of one launch on top of fastgate's own, with those of its service `copy`, and
    /// the inherited names it must not see: the launcher's own, and the copy's, which lead to
    /// another database. The copy's secrets are hidden from then on, as the run's own are, because
    /// the launch may print them. What the launch was `given` for its own comes last.
    pub(super) fn bound_env<'c>(
        &'c self,
        extra: &[(String, String)],
        copy: Option<&'c Copy>,
        given: Option<&Given<'_>>,
    ) -> (Vec<(String, String)>, Vec<&'c str>) {
        let copy = copy.or(self.connections.as_deref());
        let mut extra = extra.to_vec();
        extra.extend(self.exports.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Some(copy) = copy {
            // What the runner adds of its own, such as Cargo's `[env]`, is judged by the rule that
            // judged the inherited variables, and the copy's own settings come last.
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
        env.extend(given.into_iter().flat_map(Given::variables));
        let own = own.iter().map(String::as_str);
        (
            env,
            self.removed_env
                .iter()
                .map(String::as_str)
                .chain(own)
                .collect(),
        )
    }

    /// New values of what the target asks for, for one launch with these variables and this `copy`.
    pub(super) fn given(
        &self,
        extra: &[(String, String)],
        copy: Option<&Copy>,
    ) -> fastgate_diag::Result<Option<Given<'_>>> {
        let Some(requests) = &self.requests else {
            return Ok(None);
        };
        let copy = copy.or(self.connections.as_deref());
        let served = |name: &str| {
            let own = extra.iter().rev().find(|(key, _)| key == name);
            let own = own.map(|(_, value)| value);
            let own = own.or_else(|| self.exports.get(name));
            own.or_else(|| copy?.set.get(name)).cloned()
        };
        let given = requests.draw(served);
        let given = given.map_err(|why| Diagnostic::error(&code::CANNOT_START, why).boxed())?;
        if !given.texts.is_empty() {
            self.hide(&given.texts);
        }
        Ok(Some(given))
    }

    /// [`Self::bound_env`] of a build, whose `opening` sets some variables itself.
    pub(super) fn build_env<'c>(
        &'c self,
        extra: &[(String, String)],
        opening: Option<&'c Opening>,
    ) -> (Vec<(String, String)>, Vec<&'c str>) {
        let (mut env, mut removed) = self.bound_env(extra, None, None);
        let sets = opening.map_or(&[][..], |opening| opening.sets);
        env.retain(|(name, _)| !sets.contains(&name.as_str()));
        removed.extend(sets);
        (env, removed)
    }

    /// All variables that the `wrap` of such a build starts with, or `None` when one is not text.
    pub(crate) fn whole_build_env(
        &self,
        extra: &[(String, String)],
        opening: &Opening,
    ) -> Option<BTreeMap<String, String>> {
        let (mut env, removed) = self.build_env(extra, Some(opening));
        self.names_tmpdir(&mut env).ok()?;
        let stripped = fastgate_base::env::LAUNCHER_STRIPPED_NAMES;
        let launch = fastgate_base::env::LaunchEnv {
            set: env.into_iter().collect(),
            isolated: self.isolated_environment,
            removed: (removed.into_iter().chain(stripped))
                .map(str::to_owned)
                .collect(),
        };
        launch.whole(std::env::vars_os())
    }

    /// The words that start before every command, and the folder where they do.
    pub(crate) fn wrap(&self) -> (&[String], &Path) {
        (&self.wrap, &self.root)
    }

    /// Adds the run's own `TMPDIR` to `env` when the start inherits nothing.
    pub(super) fn names_tmpdir(
        &self,
        env: &mut Vec<(String, String)>,
    ) -> fastgate_diag::Result<()> {
        if self.isolated_environment && self.queue_controls_tmpdir() {
            let tmpdir = std::env::var("TMPDIR")
                .map_err(|_| Diagnostic::error(&code::CANNOT_START, super::texts::NO_TMPDIR))?;
            env.push(("TMPDIR".to_owned(), tmpdir));
        }
        Ok(())
    }

    pub(super) fn queue_controls_tmpdir(&self) -> bool {
        self.work_check.is_some() && super::metered_tmpdir()
    }

    /// The file that start `n` marks as begun. A target's name can hold dots, so nothing of it may
    /// be taken for an extension: targets that run at once would share one marker.
    fn marker(&self, n: u32) -> std::path::PathBuf {
        let named = self.file_markers.clone();
        let named = named.unwrap_or_else(|| self.log_path.with_extension(""));
        let mut name = named.into_os_string();
        name.push(format!(".guard{n}"));
        name.into()
    }

    /// The whole command line of `argv` behind the words of its `opening`, the guard's marker, and
    /// the settings to start it with. Under a guard, the settings are carried past the guard's own programs, which run with fastgate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    pub(super) fn command_line(
        &self,
        (opening, argv): (&[String], &[String]),
        mut env: Vec<(String, String)>,
        removed: &[&str],
        low: bool,
    ) -> fastgate_diag::Result<ChildArgs> {
        self.names_tmpdir(&mut env)?;
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self.marker(n);
        let first = if low { yielding() } else { Vec::new() };
        let mut argv = crate::language::wrapped(&self.wrap, opening.iter().chain(argv));
        argv.splice(..0, first);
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
        let composed = self.home.compose(&spec)?;
        let marker = spec.marker;
        Ok(ChildArgs {
            raw_argv: argv,
            marker,
            composed,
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
            .start_composed(&args.composed, &self.root, &mut gate, self.hold_unit)
    }

    /// Retires the target invocation, or the owned descendants of an unguarded run.
    pub(super) fn kill_tree(&self) {
        if let Err(why) = self.home.kill() {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::logs::TextLog;
    use std::collections::BTreeMap;

    #[test]
    fn targets_of_one_boundary_never_share_a_marker() {
        let folder = tempfile::tempdir().expect("a folder");
        let markers = ["store.unit", "store.database"].map(|target| {
            let log = folder.path().join(format!("{target}.log"));
            let file = std::fs::File::create(&log).expect("the log");
            let (root, env) = (folder.path(), BTreeMap::new());
            let mut launcher =
                Launcher::with_log(root, &[], &env, log.clone(), TextLog::new(file), None);
            let own = launcher.marker(0);
            launcher.file_markers = Some(log.with_file_name(format!("{target}-1")));
            [own, launcher.marker(0)]
        });
        let names: std::collections::BTreeSet<_> = markers.concat().into_iter().collect();
        assert_eq!(names.len(), 4, "{names:?}");
    }

    /// Every system starts a command through the same two calls, and only one of them counts it.
    #[test]
    fn the_trace_counts_one_child_for_each_command_a_launcher_starts() {
        if crate::test_process::reran() {
            return;
        }
        fastgate_base::trace::init_starter();
        let _adopting = fastgate_exec::process::owned::adopt_orphans().expect("the reaper");
        let folder = tempfile::tempdir().expect("a folder");
        fastgate_exec::process::owned::own_scratch(folder.path());
        let log = folder.path().join("target.log");
        let launcher = Launcher::with_log(
            folder.path(),
            &[],
            &BTreeMap::new(),
            log.clone(),
            TextLog::new(std::fs::File::create(&log).expect("the log")),
            None,
        );
        // This test program, asked for a test it does not have, runs on every system.
        let program = std::env::current_exe().expect("the test program");
        let argv = [program.to_str().expect("its path"), "--exact", "none"].map(str::to_owned);
        let count = || fastgate_base::trace::snapshot().counts.child_processes;
        for started in 1..=2 {
            let ended = launcher.run(&argv, &[], std::time::Duration::from_secs(60), &mut |_| {
                false
            });
            assert_eq!(ended.expect("the command runs").exit, Some(0));
            assert_eq!(count(), started);
        }
        assert!(launcher.finish().faults.is_empty());
    }
}
