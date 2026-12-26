//! The programs that a target is run with: each is found as the target's own search finds it, and is
//! read whole.

use super::listing::Listing;
use super::managers::{self, Program, Which};
use super::{Request, blocked, refusal};
use crate::Unkeyable;
use crate::input::InputKind;
use fastgate_base::executable::{candidates, passed_by};
use fastgate_base::forbidden;
use fastgate_base::parallel::ordered_beside_waits;
use fastgate_base::path::{AskedPaths, GuardedPath};
use fastgate_base::threads;
use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The most threads that ask version managers at once in one snapshot.
const MAX_THREADS: usize = 8;

type ToolInputs = BTreeSet<(PathBuf, InputKind)>;
type PlacePrograms = (PathBuf, OsString, HashMap<String, (bool, Arc<ToolInputs>)>);

/// Resolved inputs for plain (non-shim) programs and misses within one moment, so each word is
/// resolved once across all targets of a run. The `bool` records whether an executable was found.
#[derive(Default)]
pub(super) struct Resolved(Mutex<Vec<PlacePrograms>>);

/// One search for the programs of a target.
#[derive(Clone, Copy)]
pub(super) struct Search<'a> {
    pub(super) request: &'a Request<'a>,
    /// The answers of the look that searches.
    pub(super) paths: &'a AskedPaths,
    /// Called right before a wait for a version manager.
    pub(super) waits: &'a (dyn Fn() + Sync),
}

pub(super) fn tools(request: &Request<'_>, listing: &Listing<'_>) -> Result<ToolInputs, Unkeyable> {
    let mut names: BTreeSet<&str> = request.around.programs.iter().copied().collect();
    names.extend(request.tools.iter().map(String::as_str));
    let mut inputs = BTreeSet::new();
    let mut uncached = Vec::new();
    {
        let cache = listing
            .resolved_programs
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let place = cache
            .iter()
            .find(|(cwd, search, _)| cwd == request.cwd && search == request.search);
        for name in names {
            match place.and_then(|(_, _, map)| map.get(name)) {
                Some((found, cached)) => {
                    if !*found && request.tools.iter().any(|required| required == name) {
                        return Err(refusal("a declared command executable was not found"));
                    }
                    inputs.extend(cached.iter().cloned());
                }
                None => uncached.push(name),
            }
        }
    }
    if uncached.is_empty() {
        return Ok(inputs);
    }
    let paths = listing.paths();
    let work = |name: &&str, waits: &(dyn Fn() + Sync)| {
        let search = Search {
            request,
            paths,
            waits,
        };
        resolve_one(search, name)
            .map(|(found, inputs, cacheable)| ((*name).to_owned(), found, inputs, cacheable))
    };
    let threads = threads::own_or_one().min(MAX_THREADS);
    let mut to_cache = Vec::new();
    for resolved in ordered_beside_waits(&uncached, threads, work) {
        let unfinished = || refusal("a tool resolution worker did not finish");
        let (name, found, tool_inputs, cacheable) = resolved.ok_or_else(unfinished)??;
        if !found && request.tools.iter().any(|required| required == &name) {
            return Err(refusal("a declared command executable was not found"));
        }
        inputs.extend(tool_inputs.iter().cloned());
        if cacheable {
            to_cache.push((name, (found, Arc::new(tool_inputs))));
        }
    }
    if !to_cache.is_empty() {
        let mut cache = listing
            .resolved_programs
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pos = cache
            .iter()
            .position(|(cwd, search, _)| cwd == request.cwd && search == request.search)
            .unwrap_or_else(|| {
                cache.push((
                    request.cwd.to_owned(),
                    request.search.to_owned(),
                    HashMap::new(),
                ));
                cache.len() - 1
            });
        let map = &mut cache[pos].2;
        for (name, entry) in to_cache {
            map.entry(name).or_insert(entry);
        }
    }
    Ok(inputs)
}

fn resolve_one(search: Search<'_>, name: &str) -> Result<(bool, ToolInputs, bool), Unkeyable> {
    let mut inputs = BTreeSet::new();
    let (found, cacheable) = resolve_tracking(search, name, &mut inputs)?;
    let has_found = match found {
        Some(path) => {
            executable(&mut inputs, path, search.paths)?;
            true
        }
        None => false,
    };
    Ok((has_found, inputs, cacheable))
}

/// The program `name` starts for the target: the first one its search path finds, or the one a
/// version manager starts in its place. Each place looked at joins `inputs`, and so does a manager
/// whose own program the choice rests on.
pub(super) fn resolve(
    search: Search<'_>,
    name: &str,
    inputs: &mut ToolInputs,
) -> Result<Option<PathBuf>, Unkeyable> {
    Ok(resolve_tracking(search, name, inputs)?.0)
}

fn resolve_tracking(
    search: Search<'_>,
    name: &str,
    inputs: &mut ToolInputs,
) -> Result<(Option<PathBuf>, bool), Unkeyable> {
    let Search { request, paths, .. } = search;
    let asked = Mutex::default();
    let noted = (request.around.which).map(|which| managers::noting(which, &asked));
    let noted = noted.map(|which| {
        move |manager: &Path, name: &str| {
            if (request.around.unasked).is_none_or(|unasked| unasked(manager, name)) {
                (search.waits)();
            }
            which(manager, name)
        }
    });
    let which = noted.as_ref().map(|which| which as &Which<'_>);
    let place = (request.cwd, request.search, paths);
    let found = locate(place, name, which, |path| {
        inputs.insert((path.to_owned(), InputKind::Metadata));
    })?;
    drop(noted);
    let managers = asked.into_inner().unwrap_or_else(PoisonError::into_inner);
    let cacheable = managers.is_empty();
    for manager in managers {
        executable(inputs, manager, paths)?;
    }
    Ok((found, cacheable))
}

/// The folder and the search path that a program is looked for with, and the answers of the look
/// that looks for it.
pub(super) type SearchPlace<'a> = (&'a Path, &'a OsStr, &'a AskedPaths);

/// Find the executable selected by the target's path and version manager.
pub fn program(
    cwd: &Path,
    search: &OsStr,
    name: &str,
    which: &Which<'_>,
) -> Result<Option<PathBuf>, Unkeyable> {
    program_in((cwd, search, &AskedPaths::default()), name, which)
}

/// [`program`], as part of the look that the answers are of.
pub fn program_in(
    place: (&Path, &OsStr, &AskedPaths),
    name: &str,
    which: &Which<'_>,
) -> Result<Option<PathBuf>, Unkeyable> {
    locate(place, name, Some(which), |_| {})
}

fn locate(
    (cwd, search, paths): SearchPlace<'_>,
    name: &str,
    which: Option<&Which<'_>>,
    mut seen: impl FnMut(&Path),
) -> Result<Option<PathBuf>, Unkeyable> {
    for path in candidates(cwd, search, name) {
        let resolved = match paths.inspect_guarded(&path) {
            GuardedPath::Safe(resolved) => resolved,
            GuardedPath::Unsearchable => continue,
            GuardedPath::Blocked if passed_by(&path) => continue,
            GuardedPath::Blocked => {
                return Err(blocked("an executable lookup", &path));
            }
        };
        seen(&path);
        if !paths.is_executable(&resolved) {
            continue;
        }
        match managers::classify(&path, (cwd, search, paths), which)? {
            Program::Itself => return Ok(Some(path)),
            Program::StandsFor(chosen) => return Ok(Some(chosen)),
            Program::Idle => {}
        }
    }
    Ok(None)
}

fn executable(inputs: &mut ToolInputs, path: PathBuf, paths: &AskedPaths) -> Result<(), Unkeyable> {
    let canonical = paths
        .canonical(&path)
        .ok_or_else(|| refusal("a declared tool could not be resolved"))?;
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

    /// A search in a look of its own.
    fn locate(
        cwd: &Path,
        search: &OsStr,
        name: &str,
        which: Option<&Which<'_>>,
        seen: impl FnMut(&Path),
    ) -> Result<Option<PathBuf>, Unkeyable> {
        let place = (cwd, search, &AskedPaths::default());
        super::locate(place, name, which, seen)
    }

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
