//! The target's common log and the retirement check shared by its file launches.

#[cfg(target_os = "linux")]
use super::{GRACE, retire, tree};
use super::{Launcher, Retire, owned, redact::Redactor, scope};
use crate::folder::Folder;
use crate::machine::Share;
use fastgate_diag::{Diagnostic, codes::run as code};
#[cfg(target_os = "linux")]
use fastgate_exec::capabilities::{Kind, Proof, Reach};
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
    let log = TextLog::new(file);
    #[cfg(target_os = "linux")]
    let log = {
        let mut log = log;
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
        })?
    };
    #[cfg(not(target_os = "linux"))]
    let _ = share;
    Ok(log)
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

    #[cfg(target_os = "linux")]
    pub(crate) fn publish(&self) -> std::io::Result<()> {
        super::lock(&self.file).publish()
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
        #[cfg(target_os = "linux")]
        if self.scoped() && self.lease_slice.is_none() {
            return Err(fastgate_exec::process::guard::unavailable(
                "native cases require an enclosing scoped allocation",
            ));
        }
        use owned::WorkPhase;
        if let Some(check) = &self.work_check {
            check(WorkPhase::Preflight, Some(deadline), &mut || Ok(()))?;
            check(WorkPhase::Handoff, Some(deadline), &mut || Ok(()))?;
        }
        #[cfg(target_os = "linux")]
        fastgate_exec::process::native_case::verify_allocation(self.lease_slice.as_deref())
            .map_err(|why| fastgate_exec::process::guard::unavailable(&why.to_string()))?;
        // A managed allocation's cases run under its systemd slice; local cases run in process
        // groups under this process as their reaper.
        #[cfg(target_os = "linux")]
        let backend = if self.lease_slice.is_some() {
            Kind::Systemd
        } else {
            Kind::Group
        };
        #[cfg(target_os = "linux")]
        if !retires_case_trees(backend.kill(), backend.retirement()) {
            return Err(fastgate_exec::process::guard::unavailable(
                "the case backend cannot prove process-tree retirement",
            ));
        }
        Ok(())
    }

    pub fn native_case(
        &self,
        cwd: &Path,
        folder: &Folder,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: std::time::Duration,
        bytes: usize,
    ) -> fastgate_diag::Result<fastgate_exec::process::native_case::Finished> {
        #[cfg(target_os = "linux")]
        use fastgate_base::env::SLICE_ENV;
        use fastgate_base::env::{CASE_LEASE_ENV, LEASE_ENV};
        use fastgate_exec::process::native_case;
        let args: Vec<_> = self.wrap.iter().chain(argv).cloned().collect();
        let mut env = self.child_env(extra_env);
        #[cfg(target_os = "linux")]
        env.retain(|(key, _)| key != SLICE_ENV);
        #[cfg(target_os = "linux")]
        if let Some(slice) = std::env::var_os(SLICE_ENV).and_then(|s| s.into_string().ok()) {
            env.push((SLICE_ENV.to_owned(), slice));
        }
        if let Some(lease) = self.env.get(LEASE_ENV) {
            env.push((CASE_LEASE_ENV.to_owned(), lease.clone()));
        }
        let work = || {
            native_case::run(native_case::Request {
                argv: &args,
                environment: &env,
                cwd,
                evidence: folder.path(),
                cap,
                grace: self.grace,
                max_output: bytes,
            })
        };
        #[cfg(target_os = "linux")]
        let result =
            tree::with_parallel_children(work).and_then(|result| result.map_err(|e| e.to_string()));
        #[cfg(not(target_os = "linux"))]
        let result = work().map_err(|why| why.to_string());
        result.map_err(|why| Diagnostic::error(&code::INTERRUPTED, self.redact(&why)).into())
    }

    /// A new folder of one native case, named for the runner and numbered by this launcher.
    pub fn native_case_folder(
        &self,
        folder: &Folder,
        runner: &str,
    ) -> fastgate_diag::Result<Folder> {
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        folder
            .claim_child(&format!("{runner}-{index}"))
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
    }

    pub fn configured_environment(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(String::as_str)
    }
}

/// Whether a case backend's stop reaches each case's whole tree and its retirement can be shown,
/// so its case pool may start. A backend added with neither must answer here.
#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
pub fn finish_case_group() -> (Retire, Option<String>) {
    if owned::children().is_empty() && tree::no_children() == Ok(true) {
        return (Retire::Clean, None);
    }
    let (retired, why) = retire::tree(GRACE, || {});
    if retired == Retire::Unknown || !owned::children().is_empty() {
        owned::block_launches();
        return (Retire::Unknown, why);
    }
    (retired, why)
}

#[cfg(not(target_os = "linux"))]
pub fn finish_case_group() -> (Retire, Option<String>) {
    if owned::launches_blocked() {
        let why = "a native case did not prove its tree retired".to_owned();
        (Retire::Unknown, Some(why))
    } else {
        (Retire::Clean, None)
    }
}
