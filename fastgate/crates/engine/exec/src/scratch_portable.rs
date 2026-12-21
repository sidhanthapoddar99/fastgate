//! Per-run, on-disk scratch for portable workers.

use crate::process::owned;
use fastgate_base::fs::{
    file::{id_at, id_from_file},
    flock::{FileLock, open_lock_file_nonblocking},
};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::{
    fs::{self, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::{Builder, TempDir};

/// The start of every run's scratch folder name.
const PREFIX: &str = "fastgate-run-";

#[derive(Debug)]
pub struct Scratch {
    folder: Option<TempDir>,
    shared: PathBuf,
    retained: AtomicBool,
}

impl Scratch {
    pub fn start(
        home: &Path,
        _run: &str,
        _warnings: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Self> {
        let parent = scratch_parent().map_err(cannot)?;
        let folder = Builder::new()
            .prefix(PREFIX)
            .tempdir_in(parent)
            .map_err(cannot)?;
        let scratch = Self {
            folder: Some(folder),
            shared: home.join("portable-shared-outputs.lock"),
            retained: AtomicBool::new(false),
        };
        fs::create_dir(scratch.staging()).map_err(cannot)?;
        Ok(scratch)
    }

    pub fn path(&self) -> &Path {
        self.folder.as_ref().expect("live scratch").path()
    }

    pub fn staging(&self) -> PathBuf {
        self.path().join("producer-stage")
    }

    // Portable scratch is never swept without its live owner.
    pub fn native_borrower(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn producer(&self) -> io::Result<TempDir> {
        Builder::new().prefix("producer-").tempdir_in(self.path())
    }

    pub fn retain_for_recovery(&self) {
        self.retained.store(true, Ordering::Relaxed);
    }

    /// Portable scratch from an interrupted run has no process-tree retirement proof.
    pub fn sweep_only(_warnings: &mut Vec<Diagnostic>) {}

    /// Hold an exclusive OS file lock on shared step outputs so the kernel releases it when this
    /// process exits, even after an interrupt or crash.
    pub fn lock_shared_outputs(&self) -> fastgate_diag::Result<SharedOutputLock> {
        let lock = take_shared_lock(&self.shared).map_err(|why| {
            cannot(io::Error::other(format!(
                "shared step outputs could not be locked at {}: {why}",
                self.shared.display()
            )))
        })?;
        Ok(SharedOutputLock { lock: Some(lock) })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let Some(folder) = self.folder.take() else {
            return;
        };
        if self.retained.load(Ordering::Relaxed) || owned::launches_blocked() {
            eprintln!(
                "fastgate: kept unretired scratch at {}",
                folder.keep().display()
            );
        } else if let Err(why) = folder.close() {
            eprintln!("fastgate: private scratch could not be cleaned: {why}");
        }
    }
}

#[derive(Debug)]
pub struct SharedOutputLock {
    lock: Option<FileLock>,
}

impl Drop for SharedOutputLock {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take()
            && owned::stopping()
        {
            // Keep the OS lock held until stop_run finishes retiring children and exits.
            std::mem::forget(lock);
        }
    }
}

/// Acquires an exclusive OS lock on the plain file currently named `path`. The file stays on disk
/// instead of being unlinked on drop, so concurrent openers lock the same file and a killed holder
/// releases its lock through the kernel on process exit.
fn take_shared_lock(path: &Path) -> io::Result<FileLock> {
    for _ in 0..4 {
        let file = open_lock_file_nonblocking(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shared output lock must be a plain file",
            ));
        }
        let held = id_from_file(&file)?;
        let lock = FileLock::try_exclusive(file).map_err(|why| match why {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                "another run holds the shared output lock",
            ),
            TryLockError::Error(err) => err,
        })?;
        match id_at(path) {
            Ok(named) if named == held => return Ok(lock),
            Ok(_) => continue,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(why) => return Err(why),
        }
    }
    Err(io::Error::other(
        "shared output lock path changed while locking",
    ))
}

fn cannot(why: io::Error) -> Box<Diagnostic> {
    Diagnostic::error(&code::CANNOT_START, format!("private scratch: {why}")).into()
}

/// This account's run folders in the temporary folder, which a run that did not end cleanly left.
/// A run's folder goes when the run ends.
pub fn account_folders() -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(scratch_parent()?)? {
        let entry = entry?;
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(PREFIX));
        if named && entry.file_type()?.is_dir() && own(&entry.metadata()?) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

#[cfg(unix)]
fn own(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::geteuid().as_raw()
}

/// The temporary folder on Windows is the account's own.
#[cfg(windows)]
fn own(_: &fs::Metadata) -> bool {
    true
}

/// The folder run scratch is made in: the system's temporary folder.
#[cfg(not(any(test, feature = "test-scratch")))]
fn scratch_parent() -> io::Result<PathBuf> {
    Ok(std::env::temp_dir())
}

/// In a test build, the fixture's runtime folder from `FG_TEST_RUNTIME`, so no test writes the
/// account's scratch. A test build without a fixture folder fails instead.
#[cfg(any(test, feature = "test-scratch"))]
fn scratch_parent() -> io::Result<PathBuf> {
    let runtime = std::env::var_os("FG_TEST_RUNTIME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other(
                "a test build needs FG_TEST_RUNTIME, an absolute fixture runtime folder, so it \
                 never touches the account's scratch",
            )
        })?;
    fs::create_dir_all(&runtime)?;
    Ok(runtime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    const ROLE_ENV: &str = "FG_PORTABLE_LOCK_ROLE";
    const HOME_ENV: &str = "FG_PORTABLE_LOCK_HOME";
    const HELD_LINE: &str = "portable-shared-outputs-held";

    struct KillOnDrop(Child);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn shared_output_lock_holder_role() {
        if std::env::var_os(ROLE_ENV).is_none() {
            return;
        }
        let home = PathBuf::from(std::env::var_os(HOME_ENV).expect("holder home"));
        let mut warnings = Vec::new();
        let scratch = Scratch::start(&home, "holder", &mut warnings).expect("holder scratch");
        let _lock = scratch.lock_shared_outputs().expect("holder lock");
        println!("\n{HELD_LINE}");
        io::stdout().flush().expect("flush ready line");
        std::thread::sleep(Duration::from_secs(60));
    }

    fn wait_for_holder_ready(child: &mut Child) {
        let stdout = child.stdout.take().expect("holder stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).expect("read holder stdout");
            if n == 0 {
                let status = child.wait().expect("wait failed holder");
                panic!("holder exited before taking the lock: {status}");
            }
            if line.trim() == HELD_LINE {
                return;
            }
        }
    }

    #[test]
    fn killed_holder_releases_shared_output_lock_for_next_run() {
        let home = tempfile::tempdir().expect("home");
        let child_runtime = tempfile::tempdir().expect("child runtime");
        let test_name = format!(
            "{}::shared_output_lock_holder_role",
            module_path!().trim_start_matches("fastgate_exec::")
        );
        let mut holder = KillOnDrop(
            Command::new(std::env::current_exe().expect("test binary"))
                .args([&test_name, "--exact", "--nocapture", "--test-threads", "1"])
                .env(ROLE_ENV, "hold")
                .env(HOME_ENV, home.path())
                .env("FG_TEST_RUNTIME", child_runtime.path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn holder"),
        );
        wait_for_holder_ready(&mut holder.0);

        let mut warnings = Vec::new();
        let contender = Scratch::start(home.path(), "contender", &mut warnings).expect("scratch");
        let busy = contender
            .lock_shared_outputs()
            .expect_err("live holder must block contender")
            .to_string();
        assert!(
            busy.contains("another run holds the shared output lock"),
            "{busy}"
        );

        holder.0.kill().expect("kill holder");
        let status = holder.0.wait().expect("reap holder");
        assert!(!status.success(), "killed holder should exit non-zero");

        assert!(
            home.path().join("portable-shared-outputs.lock").exists(),
            "lock file stays on disk without manual cleanup"
        );
        let held = contender
            .lock_shared_outputs()
            .expect("next run proceeds after holder dies");
        assert!(
            contender.lock_shared_outputs().is_err(),
            "reacquired lock stays exclusive while held"
        );
        drop(held);
        contender
            .lock_shared_outputs()
            .expect("lock releases cleanly on drop");
    }

    #[test]
    fn leftover_lock_file_does_not_block_next_run() {
        let home = tempfile::tempdir().expect("home");
        fs::write(home.path().join("portable-shared-outputs.lock"), b"stale")
            .expect("leftover lock file");
        let mut warnings = Vec::new();
        let scratch = Scratch::start(home.path(), "next", &mut warnings).expect("scratch");
        let _lock = scratch
            .lock_shared_outputs()
            .expect("unlocked leftover file must not block next run");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_at_lock_path_is_refused() {
        let home = tempfile::tempdir().expect("home");
        let target = home.path().join("target");
        fs::write(&target, b"").expect("target");
        std::os::unix::fs::symlink(&target, home.path().join("portable-shared-outputs.lock"))
            .expect("symlink");
        let mut warnings = Vec::new();
        let scratch = Scratch::start(home.path(), "next", &mut warnings).expect("scratch");
        assert!(scratch.lock_shared_outputs().is_err());
    }
}
