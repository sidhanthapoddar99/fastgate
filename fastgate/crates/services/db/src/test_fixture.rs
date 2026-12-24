//! Disposable Docker servers used by the live tests.
//!
//! Each fixture owns a private directory and a random Docker label. Its lock survives in the
//! test's parent when a child fails. If the owner itself is killed, the next fixture on this
//! engine can retire the unlocked directory and its labelled containers.

use crate::docker;
use crate::lock::{self, Held, Mode};
use fastgate_diag::Result;
use std::fs;
use std::path::{Component, Path, PathBuf};

mod broker;
pub mod copies;
mod starter;
#[cfg(test)]
mod tests;

pub use broker::{
    admission_waiters, drop_copies_of, fill_pool, free_management_places, hold_admissions,
    management_waiters, run_file_of, server_of, server_of_run, width_of,
};
pub use starter::{Starter, WAIT_LIMIT, wait_until};

pub(crate) const LABEL: &str = "fastgate.db.fixture";
const STARTUP_REPORT_ENV: &str = "FG_DB_FIXTURE_STARTUP_REPORT";
const STARTUP_PREFIX: &str = "database fixture startup: ";
const OWNER: &str = "owner.lock";
const LAUNCH: &str = "launch.lock";
const REGISTRY: &str = "registry.lock";

pub(crate) fn startup_stage(stage: &str) {
    if std::env::var_os(STARTUP_REPORT_ENV).is_some() {
        eprintln!("{STARTUP_PREFIX}{stage}");
    }
}

/// The server of `file`'s run, held as the run's admitted command holds it, from a test that is
/// not in the run's queue scope.
pub fn joined(file: &crate::RunFile) -> fastgate_diag::Result<crate::server::Server> {
    crate::server::join(file)
}

/// Runs `builds` as on an account that has no watch left, for every build of this process.
pub fn without_watches<T>(builds: impl FnOnce() -> T) -> T {
    use std::sync::atomic::Ordering::Relaxed;
    crate::inputs::UNWATCHED.store(true, Relaxed);
    let built = builds();
    crate::inputs::UNWATCHED.store(false, Relaxed);
    built
}

pub struct Fixture {
    path: PathBuf,
    token: String,
    _owner: Held,
}

impl Fixture {
    pub fn new() -> Result<Self> {
        let registry = registry()?;
        fs::create_dir_all(&registry).map_err(|e| state(&registry, &e))?;
        let _registry = locked(&registry.join(REGISTRY), Mode::Exclusive)?;
        sweep(&registry)?;

        let token = crate::wire::random_hex(16).map_err(|e| state(&registry, &e))?;
        let path = registry.join(&token);
        fs::create_dir(&path).map_err(|e| state(&path, &e))?;
        let owner = locked(&path.join(OWNER), Mode::Exclusive)?;
        Ok(Self {
            path,
            token,
            _owner: owner,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Label a container that a fixture creates directly through the Docker CLI.
    pub fn label(&self) -> String {
        label(&self.token)
    }

    fn retire(&self) -> Result<()> {
        let registry = registry()?;
        if self.path.parent() != Some(registry.as_path()) {
            return Err(state(
                &self.path,
                &std::io::Error::other("fixture Docker engine changed"),
            ));
        }
        retire(&self.path, Some(&registry), || {
            remove_containers(&self.token)
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = self.retire() {
            // The notes hold what Docker said.
            let why = format!("{error}\n{}", error.notes.join("\n"));
            let what = format!("could not retire fixture {}: {why}", self.path.display());
            if std::thread::panicking() {
                eprintln!("{what}");
            } else {
                panic!("{what}");
            }
        }
    }
}

pub(crate) struct Launch {
    token: String,
    _in_flight: Held,
}

impl Launch {
    pub(crate) fn label(&self) -> String {
        label(&self.token)
    }
}

/// Keep cleanup behind an in-flight create. A late starter must still find its fixture owner.
pub(crate) fn launch(db_dir: &Path) -> Result<Option<Launch>> {
    let root = root()?;
    let Ok(relative) = db_dir.strip_prefix(&root) else {
        return Ok(None);
    };
    let mut parts = relative.components();
    let (Some(Component::Normal(engine)), Some(Component::Normal(token))) =
        (parts.next(), parts.next())
    else {
        return Err(state(
            db_dir,
            &std::io::Error::other("invalid fixture path"),
        ));
    };
    let (current, _) = docker::engine_memory()?;
    if engine != current.as_str() {
        return Err(state(
            db_dir,
            &std::io::Error::other("fixture Docker engine changed"),
        ));
    }
    let token = token
        .to_str()
        .filter(|token| is_token(token))
        .ok_or_else(|| state(db_dir, &std::io::Error::other("invalid fixture token")))?;
    let path = root.join(engine).join(token);
    let in_flight = locked(&path.join(LAUNCH), Mode::Shared)?;
    if unheld(&path)?.is_some() {
        return Err(state(
            db_dir,
            &std::io::Error::other("fixture owner has exited"),
        ));
    }
    Ok(Some(Launch {
        token: token.to_owned(),
        _in_flight: in_flight,
    }))
}

fn sweep(registry: &Path) -> Result<()> {
    for entry in fs::read_dir(registry).map_err(|e| state(registry, &e))? {
        let entry = entry.map_err(|e| state(registry, &e))?;
        let name = entry.file_name();
        let Some(token) = name.to_str().filter(|name| is_token(name)) else {
            continue;
        };
        let path = entry.path();
        if entry.file_type().map_err(|e| state(&path, &e))?.is_dir()
            && let Some(_owner) = unheld(&path)?
        {
            retire(&path, None, || remove_containers(token))?;
        }
    }
    Ok(())
}

fn retire(path: &Path, registry: Option<&Path>, remove: impl FnOnce() -> Result<()>) -> Result<()> {
    let _in_flight = locked(&path.join(LAUNCH), Mode::Exclusive)?;
    remove()?;
    // The live owner keeps the sweep away while Docker runs. Only directory removal
    // needs the registry lock. The orphan sweep already holds it before calling here.
    let _registry = registry
        .map(|registry| locked(&registry.join(REGISTRY), Mode::Exclusive))
        .transpose()?;
    fs::remove_dir_all(path).map_err(|e| state(path, &e))
}

fn remove_containers(token: &str) -> Result<()> {
    let mut errors: Option<Box<fastgate_diag::Diagnostic>> = None;
    for container in docker::list_with_label(LABEL, token)? {
        if let Err(error) = docker::remove_fixture(&container.id, token) {
            match errors.as_mut() {
                Some(first) => first.notes.push(error.to_string()),
                None => errors = Some(error),
            }
        }
    }
    errors.map_or(Ok(()), Err)
}

fn unheld(path: &Path) -> Result<Option<Held>> {
    let path = path.join(OWNER);
    lock::try_acquire(&path, Mode::Exclusive).map_err(|e| state(&path, &e))
}

fn locked(path: &Path, mode: Mode) -> Result<Held> {
    lock::acquire(path, mode).map_err(|e| state(path, &e))
}

fn root() -> Result<PathBuf> {
    lock::admission_dir()
        .map(|path| path.join("fixtures"))
        .map_err(|e| state(Path::new("database fixture registry"), &e))
}

fn registry() -> Result<PathBuf> {
    let (engine, _) = docker::engine_memory()?;
    Ok(root()?.join(engine))
}

fn state(path: &Path, error: &std::io::Error) -> Box<fastgate_diag::Diagnostic> {
    crate::server::state_error(path, "used for a database fixture", error)
}

fn is_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn label(token: &str) -> String {
    format!("{LABEL}={token}")
}
