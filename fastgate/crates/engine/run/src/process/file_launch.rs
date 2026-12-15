//! The target's common log and the retirement check shared by its file launches.

use super::{GRACE, Launcher, Retire, owned, redact::Redactor, scope};
use crate::machine::Share;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::capabilities::{Proof, Reach};
use fastgate_opens::Scope;
use fastgate_store::logs::TextLog;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Instant;

pub(crate) struct FileLog {
    file: Arc<Mutex<TextLog>>,
    path: PathBuf,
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
        })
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
    ) -> Launcher {
        let mut launcher = Launcher::with_shared_log(
            cwd,
            wrap,
            env,
            self.path.clone(),
            self.file.clone(),
            slice,
            Redactor::from_process(env).with_arguments(wrap),
        );
        launcher.file_markers = Some(folder.path().join("case"));
        launcher
    }
}

impl Launcher {
    /// Verify the enclosing allocation once, before its native case pool starts.
    pub fn authorize_native_cases(&self, deadline: Instant) -> fastgate_diag::Result<()> {
        let _auth = fastgate_base::trace::span("authorize_cases");
        if self.scoped() && self.lease_slice.is_none() {
            return Err(fastgate_exec::process::guard::unavailable(
                super::texts::NATIVE_NEEDS_ALLOCATION,
            ));
        }
        use owned::WorkPhase;
        if let Some(check) = &self.work_check {
            // Native cases do not bracket a scope spawn, so one preflight check already verifies
            // the enclosing lease, disk space and memory floor without a redundant second pass.
            check(WorkPhase::Preflight, Some(deadline), &mut || Ok(()))?;
        }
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

    /// Runs one native case in its own folder.
    pub fn native_case(
        &self,
        case: NativeCase<'_>,
    ) -> fastgate_diag::Result<fastgate_exec::process::native_case::Finished> {
        use fastgate_base::env::{
            CASE_LEASE_ENV, LEASE_ENV, RUN_DIR_ENV, SLICE_ENV, TEMP_CONTROL_ENV,
        };
        use fastgate_exec::process::native_case;
        let args: Vec<_> = self.wrap.iter().chain(case.argv).cloned().collect();
        let mut env = self.child_env(case.extra_env);
        env.retain(|set| !case.removed.contains(&set.0) || case.extra_env.contains(set));
        let own = case.removed.iter().map(String::as_str);
        let removed: Vec<&str> = self.removed_env.iter().copied().chain(own).collect();
        if self.isolated_environment && self.queue_controls_tmpdir() {
            let tmpdir = std::env::var("TMPDIR")
                .map_err(|_| Diagnostic::error(&code::CANNOT_START, super::texts::NO_TMPDIR))?;
            env.push(("TMPDIR".to_owned(), tmpdir));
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
        let scope = case.record.map(|root| {
            let run = env.iter().find(|(name, _)| name == RUN_DIR_ENV);
            let run = run.map(|(_, folder)| PathBuf::from(folder));
            // The lease makes both folders for the run, the second in the first.
            let lease = std::env::var_os(TEMP_CONTROL_ENV);
            let temporary = lease.as_ref().and_then(|_| std::env::var_os("TMPDIR"));
            let lease = [lease, temporary].into_iter().flatten().map(PathBuf::from);
            Scope::new(root, case.folder.path(), lease.chain(run))
        });
        self.work.case_started(Instant::now());
        let finished = native_case::run_beside_siblings(native_case::Request {
            argv: &args,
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
            record: scope.as_ref(),
        });
        // A supervisor that failed reports no CPU, so the target's CPU stays unknown.
        let cpu = finished.as_ref().ok().and_then(|done| done.cpu);
        self.work.case_ended(Instant::now(), cpu);
        finished.map_err(|why| Diagnostic::error(&code::INTERRUPTED, self.redact(&why)).into())
    }

    /// A new folder of one native case, named for the runner and numbered by this launcher.
    pub fn native_case_folder(
        &self,
        folder: &Folder,
        runner: &str,
    ) -> fastgate_diag::Result<Folder> {
        fastgate_base::trace::record_case_temp_dir();
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        folder
            .claim_child(&format!("{runner}-{index}"))
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
    }

    pub fn configured_environment(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(String::as_str)
    }

    /// Whether this launcher isolates child processes to its configured environment alone.
    pub fn is_isolated(&self) -> bool {
        self.isolated_environment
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
                if let Ok(name) = name.into_string() {
                    let folded = fastgate_base::env::fold_name(name.clone());
                    if self
                        .removed_env
                        .iter()
                        .any(|removed| fastgate_base::env::fold_name((*removed).into()) == folded)
                    {
                        continue;
                    }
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

/// One native case's launch: where it runs, what it runs, and its time and output limits.
pub struct NativeCase<'a> {
    pub cwd: &'a Path,
    pub folder: &'a Folder,
    pub argv: &'a [String],
    pub extra_env: &'a [(String, String)],
    /// Names that the case must not see with any other value than `extra_env` gives.
    pub removed: &'a [String],
    pub cap: std::time::Duration,
    /// How much of its output is kept.
    pub bytes: usize,
    /// The case is stopped once this answers true, and gives an error, never a result.
    pub stop: Option<&'a dyn Fn() -> bool>,
    /// The case belongs to a pool, which [`finish_case_group`] must end. It runs on a supervisor
    /// that runs one case after another where the host has one, and keeps its own process group,
    /// limits and capture.
    pub pooled: bool,
    /// Record what the case opens, in this checkout. Only a pooled case is recorded.
    pub record: Option<&'a Path>,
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
pub fn finish_case_group() -> (Retire, Option<String>) {
    fastgate_exec::process::native_case::finish_group(GRACE)
}
