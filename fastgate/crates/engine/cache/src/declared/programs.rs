//! The programs that a target is run with: each is found as the target's own search finds it, and is
//! read whole.

use super::managers::{self, Program, Which};
use super::{Request, blocked, refusal};
use crate::Unkeyable;
use crate::input::InputKind;
use fastgate_base::executable::{candidates, is_executable, passed_by};
use fastgate_base::forbidden;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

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
/// version manager starts in its place. Each place looked at joins `inputs`, and so does a manager
/// whose own program the choice rests on.
pub(super) fn resolve(
    request: &Request<'_>,
    name: &str,
    inputs: &mut BTreeSet<(PathBuf, InputKind)>,
) -> Result<Option<PathBuf>, Unkeyable> {
    let asked = Mutex::default();
    let noted = (request.around.which).map(|which| managers::noting(which, &asked));
    let which = noted.as_ref().map(|which| which as &Which<'_>);
    let found = locate(request.cwd, request.search, name, which, |path| {
        inputs.insert((path.to_owned(), InputKind::Metadata));
    })?;
    drop(noted);
    for manager in asked.into_inner().unwrap_or_else(PoisonError::into_inner) {
        executable(inputs, manager)?;
    }
    Ok(found)
}

/// Find the executable selected by the target's path and version manager.
pub fn program(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    which: &Which<'_>,
) -> Result<Option<PathBuf>, Unkeyable> {
    locate(cwd, search, name, Some(which), |_| {})
}

fn locate(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    which: Option<&Which<'_>>,
    mut seen: impl FnMut(&Path),
) -> Result<Option<PathBuf>, Unkeyable> {
    use fastgate_base::path::{GuardedPath, inspect_guarded};

    for path in candidates(cwd, search, name) {
        let resolved = match inspect_guarded(&path) {
            GuardedPath::Safe(resolved) => resolved,
            GuardedPath::Unsearchable => continue,
            GuardedPath::Blocked if passed_by(&path) => continue,
            GuardedPath::Blocked => {
                return Err(blocked("an executable lookup", &path));
            }
        };
        seen(&path);
        if !is_executable(&resolved) {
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn locate_refuses_ambiguous_forbidden_path_entry_without_stating_it_and_continues_on_miss() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join(".env");
        let benign_link = dir.path().join("bin-link");
        let empty_dir = dir.path().join("empty-bin");
        let real_bin = dir.path().join("real-bin");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::create_dir_all(&empty_dir).unwrap();
        std::fs::create_dir_all(&real_bin).unwrap();
        let perm = std::fs::metadata(std::env::current_exe().unwrap())
            .unwrap()
            .permissions();
        std::fs::write(secret.join("mytool"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(secret.join("mytool"), perm.clone()).unwrap();
        std::fs::write(real_bin.join("mytool"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(real_bin.join("mytool"), perm).unwrap();
        fastgate_base::fs::link::symlink(&secret, &benign_link).unwrap();

        // Ambiguous earlier candidate crossing into a forbidden dir: must refuse keying
        // (never silently key the later copy) and never call `seen` or stat the forbidden target.
        let search = OsString::from(format!("{}:{}", benign_link.display(), real_bin.display()));
        let mut observed = Vec::new();
        let err = locate(dir.path(), &search, "mytool", None, |p| {
            observed.push(p.to_path_buf());
        });
        let why = err.expect_err(
            "ambiguous forbidden earlier PATH entry must return Unkeyable instead of keying later copy",
        );
        assert!(
            why.0
                .contains("through a link fastgate cannot follow safely")
                && why
                    .0
                    .contains(&benign_link.join("mytool").display().to_string()),
            "the refusal names the link rule and the candidate: {why:?}"
        );
        assert!(
            observed.is_empty(),
            "forbidden linked parent must be rejected before seen/is_executable: {observed:?}"
        );

        // Proven miss (empty earlier dir) still proceeds cleanly to the real executable.
        let clean_search =
            OsString::from(format!("{}:{}", empty_dir.display(), real_bin.display()));
        let mut clean_observed = Vec::new();
        let found = locate(dir.path(), &clean_search, "mytool", None, |p| {
            clean_observed.push(p.to_path_buf());
        })
        .unwrap();
        assert_eq!(found, Some(real_bin.join("mytool")));
        assert_eq!(
            clean_observed,
            vec![empty_dir.join("mytool"), real_bin.join("mytool")]
        );
    }

    #[test]
    fn a_private_folder_is_a_miss_until_it_holds_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join(".cswap/session/bin");
        let real_bin = dir.path().join("real-bin");
        for (folder, name) in [(&private, "other"), (&real_bin, "mytool")] {
            std::fs::create_dir_all(folder).unwrap();
            let own = std::env::current_exe().unwrap();
            std::fs::copy(own, folder.join(name)).unwrap();
        }
        let missing = dir.path().join("none/../.env/bin");
        let search = std::env::join_paths([&private, &missing, &real_bin]).unwrap();
        let mut observed = Vec::new();
        let found = locate(dir.path(), &search, "mytool", None, |p| {
            observed.push(p.to_path_buf());
        });
        assert_eq!(found.unwrap(), Some(real_bin.join("mytool")));
        assert_eq!(observed, vec![real_bin.join("mytool")]);

        std::fs::rename(private.join("other"), private.join("mytool")).unwrap();
        let why = locate(dir.path(), &search, "mytool", None, |_| {}).unwrap_err();
        let folder = dir.path().join(".cswap").display().to_string();
        assert!(
            why.0
                .contains(&format!("an executable lookup crosses `{folder}`"))
                && why.0.contains("never opens"),
            "{why:?}"
        );
    }

    #[test]
    fn locate_treats_unsearchable_early_path_folder_as_proven_miss() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked-bin");
        let real_bin = dir.path().join("real-bin");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::create_dir_all(&real_bin).unwrap();
        let perm = std::fs::metadata(std::env::current_exe().unwrap())
            .unwrap()
            .permissions();
        std::fs::write(locked.join("mytool"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(locked.join("mytool"), perm.clone()).unwrap();
        std::fs::write(real_bin.join("mytool"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(real_bin.join("mytool"), perm).unwrap();

        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            }
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = Restore(locked.clone());
        if std::fs::symlink_metadata(locked.join("mytool")).is_ok() {
            // Running as root ignores 000 permissions.
            return;
        }

        let search = OsString::from(format!("{}:{}", locked.display(), real_bin.display()));
        let mut observed = Vec::new();
        let found = locate(dir.path(), &search, "mytool", None, |p| {
            observed.push(p.to_path_buf());
        });
        assert_eq!(
            found.ok().flatten(),
            Some(real_bin.join("mytool")),
            "unsearchable (EACCES) early PATH folder must be treated as a proven miss"
        );
        assert_eq!(observed, vec![real_bin.join("mytool")]);
    }
}
