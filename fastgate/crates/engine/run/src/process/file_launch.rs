//! The target's common log and the retirement check shared by its file launches.

use super::{Copy, Launcher, redact::Redactor, scope};
use crate::machine::Share;
use crate::running::Running;
use fastgate_base::fs::claimed::{Claimed as Folder, Passing};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::capabilities::{Proof, Reach};
use fastgate_exec::process::owned::WorkPhase;
use fastgate_exec::producer::Settled;
use fastgate_store::logs::TextLog;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};

pub(crate) struct FileLog {
    file: Arc<Mutex<TextLog>>,
    path: PathBuf,
    /// What every launch of the target did.
    work: Arc<super::work::Work>,
}

pub(super) fn new_log(
    folder: &Folder,
    name: &str,
    share: &dyn Share,
) -> fastgate_diag::Result<TextLog> {
    let file = folder
        .new_file(name)
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    let mut log = TextLog::new(file);
    let prepare = || -> std::io::Result<_> {
        if let Some(path) = share.staging_logs()? {
            log.stage(&path)?;
        }
        Ok(log)
    };
    prepare().map_err(|error| {
        Diagnostic::error(
            &code::CANNOT_START,
            format!("could not stage the run log: {error}"),
        )
        .into()
    })
}

impl FileLog {
    pub(crate) fn create(
        folder: &Folder,
        name: &str,
        share: &dyn Share,
    ) -> fastgate_diag::Result<Self> {
        Ok(Self {
            file: Arc::new(Mutex::new(new_log(folder, name, share)?)),
            path: folder.path().join(name),
            work: Arc::default(),
        })
    }

    /// [`Launcher::start_wait`] over all launches.
    pub(crate) fn start_wait(&self) -> Option<fastgate_diag::room::Room> {
        self.work.waits.whole()
    }

    /// The files that run now.
    pub(crate) fn running(&self) -> &Running {
        &self.work.running
    }

    pub(crate) fn publish(&self) -> std::io::Result<()> {
        lock(&self.file).publish()
    }

    pub(crate) fn launch(
        &self,
        cwd: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        folder: &Folder,
        slice: Option<scope::Slice>,
        redactor: &Redactor,
    ) -> Launcher {
        let mut launcher = Launcher::with_shared_log(
            cwd,
            wrap,
            env,
            self.path.clone(),
            self.file.clone(),
            slice,
            redactor,
        );
        launcher.file_markers = Some(folder.path().join("case"));
        launcher.work = Arc::clone(&self.work);
        launcher
    }
}

impl Launcher {
    /// Verify the enclosing allocation once, before its native case pool starts.
    pub fn authorize_native_cases(&self) -> fastgate_diag::Result<()> {
        let _auth = fastgate_base::trace::span("authorize_cases");
        if self.scoped() && self.lease_slice.is_none() {
            return Err(fastgate_exec::process::guard::unavailable(
                super::texts::NATIVE_NEEDS_ALLOCATION,
            ));
        }
        // Native cases do not bracket a scope spawn, so this one check already verifies the
        // enclosing lease, disk space and memory floor without a redundant second pass.
        self.wait_for_room()?;
        fastgate_exec::process::native_case::verify_allocation(self.lease_slice.as_deref())
            .map_err(|why| fastgate_exec::process::guard::unavailable(&why.to_string()))?;
        let backend = self.home.kind();
        if !retires_case_trees(backend.kill(), backend.retirement()) {
            return Err(fastgate_exec::process::guard::unavailable(
                super::texts::CASES_UNPROVEN,
            ));
        }
        Ok(())
    }

    /// Whether the disks still have room for the next of the target's native cases. No case checks
    /// that itself, so whoever starts many asks this before each.
    pub fn room_for_case(&self) -> fastgate_diag::Result<()> {
        let Some(check) = &self.work_check else {
            return Ok(());
        };
        check(WorkPhase::Case, None, &mut || Ok(()))
    }

    /// Runs one native case in its own folder.
    pub fn native_case(&self, case: NativeCase<'_>) -> NativeRan {
        use fastgate_base::env::{CASE_LEASE_ENV, LEASE_ENV, SLICE_ENV};
        use fastgate_exec::process::native_case;
        let given = match self.given(case.extra_env, case.copy) {
            Ok(given) => given,
            Err(why) => return NativeRan::unstarted(why),
        };
        // No other case has the variables of this one's own copy, resources or requests.
        let own = case.own_values || case.copy.is_some() || given.is_some();
        let filled = given.as_ref().map(|given| given.words(case.argv));
        let mut args = match case.low {
            true => fastgate_exec::producer::yielding(),
            false => Vec::new(),
        };
        let wrap = args.len() + self.wrap.len();
        let words = filled.as_deref().unwrap_or(case.argv);
        args.extend(crate::language::wrapped(&self.wrap, words));
        let (mut env, removed) = self.bound_env(case.extra_env, case.copy, given.as_ref());
        if let Err(why) = self.names_tmpdir(&mut env) {
            return NativeRan::unstarted(why);
        }
        env.retain(|(key, _)| key != SLICE_ENV);
        if !self.isolated_environment
            && let Some(slice) = std::env::var_os(SLICE_ENV).and_then(|s| s.into_string().ok())
        {
            env.push((SLICE_ENV.to_owned(), slice));
        }
        if let Some(lease) = self.env.get(LEASE_ENV) {
            env.push((CASE_LEASE_ENV.to_owned(), lease.clone()));
        }
        let _runs = super::clock::running();
        self.work.case_started(super::clock::now());
        if let Some(before) = case.before_start {
            before();
        }
        let ran = native_case::run_beside_siblings(native_case::Request {
            argv: &args,
            wrap: if own { 0 } else { wrap },
            environment: &env,
            cwd: case.cwd,
            evidence: case.folder.path(),
            cap: case.cap,
            grace: self.grace,
            max_output: case.bytes,
            home: &self.home,
            stop: case.stop,
            pooled: case.pooled,
            isolated: self.isolated_environment,
            removed: &removed,
        });
        // A supervisor that failed reports no CPU, so the target's CPU stays unknown.
        let cpu = ran.finished.as_ref().ok().and_then(|done| done.cpu);
        self.work.case_ended(super::clock::now(), cpu);
        let redacted =
            |why: String| Diagnostic::error(&code::INTERRUPTED, self.redact(&why)).into();
        NativeRan {
            finished: ran.finished.map_err(redacted),
            retired: ran.retired,
        }
    }

    /// Hides the secrets among `vars` in the log and the output from now on.
    pub(super) fn hide(&self, vars: &BTreeMap<String, String>) {
        let mut redactor = lock(&self.redactor);
        let pairs = vars.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        *redactor = Arc::new(Redactor::clone(&redactor).with_vars(pairs));
    }

    /// A new folder of one native case, named for the runner and numbered by this launcher. It goes
    /// with the case, unless the case left something in it.
    pub fn native_case_folder(
        &self,
        folder: &Folder,
        runner: &str,
    ) -> fastgate_diag::Result<Passing> {
        fastgate_base::trace::record_case_temp_dir();
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        folder
            .claim_child(&format!("{runner}-{index}"))
            .map(Passing::new)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
    }

    /// A variable the child processes get from this launcher, by its name in any case on Windows.
    pub fn configured_environment(&self, key: &str) -> Option<&str> {
        self.configured_as(key, fastgate_base::env::NAMES_FOLD_CASE)
    }

    /// [`Self::configured_environment`] with names compared without regard to case when
    /// `fold_case` is set, as Windows compares them, so one test on any host drives both.
    pub(crate) fn configured_as(&self, key: &str, fold_case: bool) -> Option<&str> {
        fastgate_base::env::lookup_on(&self.env, key, fold_case)
    }

    /// A variable of the environment the child processes get: the configured one, else
    /// fastgate's own unless the launcher isolates them from it. `None` for one that is not UTF-8.
    pub fn variable(&self, name: &str) -> Option<String> {
        self.variable_os(name)?.into_string().ok()
    }

    /// [`Self::variable`] with its value as the child processes get it, UTF-8 or not.
    pub fn variable_os(&self, name: &str) -> Option<std::ffi::OsString> {
        let own = self.configured_environment(name).map(Into::into);
        own.or_else(|| std::env::var_os(name).filter(|_| self.inherits(name)))
    }

    /// Whether the child processes get fastgate's own value of `name` where the launcher
    /// configures none: never when it isolates them, and never for a name it removes.
    fn inherits(&self, name: &str) -> bool {
        let fold = |name: &str| fastgate_base::env::fold_name(name.to_owned());
        let name = fold(name);
        !self.isolated_environment && !self.removed_env.iter().any(|removed| fold(removed) == name)
    }

    /// The environment a tool sees before a command wrapper can change it.
    pub fn tool_environment(
        &self,
        include: impl Fn(&str) -> bool,
    ) -> std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString> {
        let mut values = BTreeMap::new();
        let mut insert = |name: String, value| {
            let name = fastgate_base::env::fold_name(name);
            if include(&name) {
                values.insert(name.into(), value);
            }
        };
        if !self.isolated_environment {
            for (name, value) in std::env::vars_os() {
                if let Ok(name) = name.into_string()
                    && self.inherits(&name)
                {
                    insert(name, value);
                }
            }
        }
        for (name, value) in &self.env {
            insert(name.clone(), value.into());
        }
        values
    }
}

/// How a native case ended and, apart from that, whether every process it started is shown gone.
/// A case that failed may have retired, and one that passed may not have.
pub struct NativeRan {
    pub finished: fastgate_diag::Result<fastgate_exec::process::native_case::Finished>,
    pub retired: bool,
}

impl NativeRan {
    /// A case that stopped before anything of it started.
    pub fn unstarted(why: Box<Diagnostic>) -> Self {
        Self {
            finished: Err(why),
            retired: true,
        }
    }
}

/// One native case's launch: where it runs, what it runs, and its time and output limits.
pub struct NativeCase<'a> {
    /// Observe the program after waiting for services and preparing the environment.
    pub before_start: Option<&'a dyn Fn()>,
    pub cwd: &'a Path,
    pub folder: &'a Folder,
    pub argv: &'a [String],
    pub extra_env: &'a [(String, String)],
    /// Some of `extra_env` are for this case alone, such as the address of its own server.
    pub own_values: bool,
    /// The service copy the case runs on: it gets the copy's variables and none of the target's
    /// others that lead to a database.
    pub copy: Option<&'a Copy>,
    pub cap: std::time::Duration,
    /// How much of its output is kept.
    pub bytes: usize,
    /// It runs at a low priority, beside work that may need the core at any time.
    pub low: bool,
    /// The case is stopped once this answers true, and gives an error, never a result.
    pub stop: Option<&'a dyn Fn() -> bool>,
    /// The case belongs to a pool, which [`finish_case_group`] must end. It runs on a supervisor
    /// that runs one case after another where the host has one, and keeps its own process group,
    /// limits and capture.
    pub pooled: bool,
}

/// Whether a case backend's stop reaches each case's whole tree and its retirement can be shown,
/// so its case pool may start. A backend added with neither must answer here.
fn retires_case_trees(kill: Reach, retirement: Proof) -> bool {
    let reaches = match kill {
        Reach::Unit | Reach::Tracked => true,
    };
    let proves = match retirement {
        Proof::Kernel | Proof::Observed => true,
    };
    reaches && proves
}

/// Called only after every file launcher has joined and reaped its own child.
pub(crate) fn finish_case_group() -> Settled {
    super::quiet::proof(|| {
        fastgate_exec::process::native_case::finish_borrowers(super::launcher_grace())
    })
}

/// A lookup answers what the child processes get: the configured value, else fastgate's own, but
/// not when the launcher isolates them from it or removes that name from what they inherit.
#[cfg(test)]
#[test]
fn a_lookup_reads_fastgates_own_variable_only_where_a_child_inherits_it() {
    let own = std::env::var_os("PATH").expect("the test process has a PATH");
    let dir = tempfile::tempdir().expect("a folder");
    let env = BTreeMap::from([("FG_CONFIGURED".to_owned(), "set".to_owned())]);
    let launcher = |isolated, removed: &[&'static str]| {
        let log = dir.path().join(format!("{isolated}-{}.log", removed.len()));
        let file = std::fs::File::create(&log).expect("a log");
        Launcher::with_log(dir.path(), &[], &env, log, TextLog::new(file), None)
            .with_removed_env(removed.iter().map(|&name| name.to_owned()).collect())
            .with_isolated_environment(isolated)
    };
    for (launcher, inherited) in [
        (launcher(false, &[]), Some(own)),
        (launcher(true, &[]), None),
        (launcher(false, &["PATH"]), None),
    ] {
        assert_eq!(launcher.variable_os("PATH"), inherited);
        assert_eq!(launcher.variable("FG_CONFIGURED").as_deref(), Some("set"));
        let tool = launcher.tool_environment(|_| true);
        assert_eq!(tool.get(std::ffi::OsStr::new("PATH")).cloned(), inherited);
    }
}
