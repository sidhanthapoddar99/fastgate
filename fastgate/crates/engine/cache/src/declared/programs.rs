//! The programs that a target is run with: each is found as the target's own search finds it, and is
//! read whole.

use super::managers::{self, Program};
use super::{Request, refusal};
use crate::Unkeyable;
use crate::input::InputKind;
use fastgate_base::executable::{candidates, is_executable};
use fastgate_base::forbidden;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Maximum scoped threads used to resolve version-manager shims concurrently for one snapshot.
const MAX_RESOLVE_THREADS: usize = 8;

pub(super) fn tools(request: &Request<'_>) -> Result<BTreeSet<(PathBuf, InputKind)>, Unkeyable> {
    let mut names: BTreeSet<&str> = request.around.programs.iter().copied().collect();
    names.extend(request.tools.iter().map(String::as_str));
    if request.around.which.is_none() || names.len() <= 1 {
        let mut inputs = BTreeSet::new();
        for name in names {
            resolve_one(request, name, &mut inputs)?;
        }
        return Ok(inputs);
    }
    let names: Vec<&str> = names.into_iter().collect();
    let results = resolve_parallel(request, &names);
    let mut inputs = BTreeSet::new();
    for result in results {
        inputs.extend(result?);
    }
    Ok(inputs)
}

fn resolve_one(
    request: &Request<'_>,
    name: &str,
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
) -> Result<(), Unkeyable> {
    let Some(path) = resolve(request, name, inputs)? else {
        if request.tools.iter().any(|required| required == name) {
            return Err(refusal("a declared command executable was not found"));
        }
        return Ok(());
    };
    executable(inputs, path)
}

type ToolInputs = BTreeSet<(PathBuf, InputKind)>;

fn resolve_parallel(request: &Request<'_>, names: &[&str]) -> Vec<Result<ToolInputs, Unkeyable>> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let width = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(MAX_RESOLVE_THREADS)
        .min(names.len());
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<Result<ToolInputs, Unkeyable>>>> =
        names.iter().map(|_| Mutex::new(None)).collect();
    let drain = || {
        while let Some((name, slot)) = {
            let index = next.fetch_add(1, Ordering::Relaxed);
            names.get(index).zip(slots.get(index))
        } {
            let mut local = BTreeSet::new();
            let outcome = resolve_one(request, name, &mut local).map(|()| local);
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..width.saturating_sub(1) {
            if std::thread::Builder::new()
                .spawn_scoped(scope, drain)
                .is_err()
            {
                break;
            }
        }
        drain();
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .unwrap_or_else(|| Err(refusal("a tool resolution worker did not finish")))
        })
        .collect()
}

/// The program `name` starts for the target: the first one its search path finds, or the one a
/// version manager starts in its place. Each place looked at joins `inputs`.
pub(super) fn resolve(
    request: &Request<'_>,
    name: &str,
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
) -> Result<Option<PathBuf>, Unkeyable> {
    locate(
        request.cwd,
        request.search,
        name,
        request.around.which,
        |path| {
            inputs.insert((path.to_owned(), InputKind::Metadata));
        },
    )
}

/// Find the executable selected by the target's path and version manager.
pub fn program(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    which: &super::Which<'_>,
) -> Result<Option<PathBuf>, Unkeyable> {
    locate(cwd, search, name, Some(which), |_| {})
}

fn locate(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    which: Option<&super::Which<'_>>,
    mut seen: impl FnMut(&Path),
) -> Result<Option<PathBuf>, Unkeyable> {
    for path in candidates(cwd, search, name) {
        if forbidden(&path) {
            continue;
        }
        seen(&path);
        if !is_executable(&path) {
            continue;
        }
        match managers::classify(&path, (cwd, search), which)? {
            Program::Itself => return Ok(Some(path)),
            Program::StandsFor(chosen) => return Ok(Some(chosen)),
            Program::Idle => {}
        }
    }
    Ok(None)
}

fn executable(inputs: &mut BTreeSet<(PathBuf, InputKind)>, path: PathBuf) -> Result<(), Unkeyable> {
    let canonical = fastgate_base::path::canonical(&path)
        .map_err(|_| refusal("a declared tool could not be resolved"))?;
    if forbidden(&canonical) {
        return Err(refusal("a declared tool resolves through a private path"));
    }
    inputs.insert((path, InputKind::Executable));
    inputs.insert((canonical, InputKind::Executable));
    Ok(())
}

/// A target inherits PATH unless its own command environment sets it.
pub fn search(environment: &[(OsString, OsString)]) -> OsString {
    environment
        .iter()
        .find(|(name, _)| name == "PATH")
        .map_or_else(default_search, |(_, value)| value.clone())
}

#[cfg(unix)]
fn default_search() -> OsString {
    OsString::from("/usr/local/bin:/usr/bin:/bin")
}

#[cfg(windows)]
fn default_search() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}
