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

pub(super) fn tools(request: &Request<'_>) -> Result<BTreeSet<(PathBuf, InputKind)>, Unkeyable> {
    let mut inputs = BTreeSet::new();
    let mut names: BTreeSet<&str> = request.around.programs.iter().copied().collect();
    names.extend(request.tools.iter().map(String::as_str));
    for name in names {
        let Some(path) = resolve(request, name, &mut inputs)? else {
            if request.tools.iter().any(|required| required == name) {
                return Err(refusal("a declared command executable was not found"));
            }
            continue;
        };
        executable(&mut inputs, path)?;
    }
    Ok(inputs)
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
