//! The target's common log and the retirement check shared by its file launches.

use super::{GRACE, Launcher, Retire, lock, owned, redact::Redactor, retire, scope, tree};
use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Instant;

pub(crate) struct FileLog {
    file: Arc<Mutex<File>>,
    path: PathBuf,
}

impl FileLog {
    pub(crate) fn create(folder: &Folder, name: &str) -> fastgate_diag::Result<Self> {
        let file = folder
            .new_file(name)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            path: folder.path().join(name),
        })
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
    /// Keeps a case's working directory and process tree separate while sharing the target log.
    pub(crate) fn for_case(
        &self,
        cwd: &Path,
        folder: &Folder,
        deadline: Instant,
    ) -> fastgate_diag::Result<(Self, Folder)> {
        let bad = |why| Diagnostic::error(&code::CANNOT_START, why);
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = folder.claim_child(&format!("rust-{index}")).map_err(bad)?;
        let slice = lock(&self.slice)
            .as_ref()
            .map(|slice| slice.case(index as usize, deadline))
            .transpose()
            .map_err(bad)?;
        let mut launcher = Self::with_shared_log(
            cwd,
            &self.wrap,
            &self.env,
            self.log_path.clone(),
            self.log.clone(),
            slice,
            self.redactor.clone(),
        );
        launcher.file_markers = Some(marker.path().join("case"));
        if launcher.scoped()
            && let Some(lease) = self.env.get(fastgate_queue::LEASE_ENV)
        {
            use fastgate_process::process::capture::CASE_LEASE_ENV;
            launcher
                .env
                .insert(CASE_LEASE_ENV.to_owned(), lease.clone());
        }
        launcher.work_check.clone_from(&self.work_check);
        launcher.lease_slice.clone_from(&self.lease_slice);
        launcher.hold_unit = self.hold_unit;
        Ok((launcher, marker))
    }

    /// Verify the enclosing allocation once, before its native case pool starts.
    pub(crate) fn authorize_native_cases(&self, deadline: Instant) -> fastgate_diag::Result<()> {
        if self.writes.is_some() {
            return Err(Diagnostic::error(
                &code::CANNOT_START,
                "native cases cannot inherit a sealed producer",
            )
            .into());
        }
        use owned::WorkPhase;
        if let Some(check) = &self.work_check {
            check(WorkPhase::Preflight, Some(deadline), &mut || Ok(()))?;
            check(WorkPhase::Handoff, Some(deadline), &mut || Ok(()))?;
        }
        if let Some(path) = &self.lease_slice {
            let own = std::fs::read_to_string("/proc/self/cgroup")
                .map_err(|e| Diagnostic::error(&code::CANNOT_START, e.to_string()))?;
            if !own.lines().any(|line| {
                line.strip_prefix("0::/")
                    .is_some_and(|part| Path::new("/sys/fs/cgroup").join(part).starts_with(path))
            }) {
                return Err(crate::guard::unavailable(
                    "case workers are outside their queue allocation",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn native_case(
        &self,
        cwd: &Path,
        folder: &Folder,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: std::time::Duration,
        bytes: usize,
    ) -> fastgate_diag::Result<fastgate_process::process::native_case::Finished> {
        use fastgate_process::process::{capture::CASE_LEASE_ENV, native_case};
        let args: Vec<_> = self.wrap.iter().chain(argv).cloned().collect();
        let mut env = self.child_env(extra_env);
        env.retain(|(key, _)| key != scope::SLICE_ENV);
        if let Some(slice) = std::env::var_os(scope::SLICE_ENV).and_then(|s| s.into_string().ok()) {
            env.push((scope::SLICE_ENV.to_owned(), slice));
        }
        if let Some(lease) = self.env.get(fastgate_queue::LEASE_ENV) {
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
        tree::with_parallel_children(work)
            .and_then(|result| result.map_err(|e| e.to_string()))
            .map_err(|why| Diagnostic::error(&code::INTERRUPTED, self.redact(&why)).into())
    }

    pub(crate) fn native_case_folder(&self, folder: &Folder) -> fastgate_diag::Result<Folder> {
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        folder
            .claim_child(&format!("rust-{index}"))
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
    }

    pub(crate) fn configured_environment(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(String::as_str)
    }
}

/// Called only after every file launcher has joined and reaped its own child.
pub(crate) fn finish_case_group() -> (Retire, Option<String>) {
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
