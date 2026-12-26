//! Programs a version manager chooses. The file on the search path is the same for every version,
//! so it says nothing about what runs: the manager itself is asked which file it starts, and that
//! file is the input.

use super::programs::SearchPlace;
use super::{blocked, refusal};
use crate::Unkeyable;
use fastgate_base::executable::{candidates, passed_by};
use fastgate_base::path::{AskedPaths, GuardedPath};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// Asks a version manager, from the target's folder and in its environment, which file it starts
/// for a program. `None` when it starts none here.
pub type Which<'a> = dyn Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a;

/// Whether the answer of [`Which`] takes a while, because nobody asked for it yet. The one that is told
/// so asks next, and all others only take its answer.
pub type Unasked<'a> = dyn Fn(&Path, &str) -> bool + Sync + 'a;

/// The managers that keep one `shims` folder in their own folder, which carries their name.
const WITH_SHIMS: [&str; 7] = ["asdf", "goenv", "jenv", "mise", "nodenv", "pyenv", "rbenv"];

/// How many links one after another the system follows.
const MAX_LINKS: usize = 40;

/// Whether a version manager can choose by the variable `name`: where a user's files and settings
/// are, or a variable of the manager's own, such as `PYENV_VERSION`.
pub fn manager_reads(name: &str) -> bool {
    let own = |manager: &str| {
        let rest = name.strip_prefix(&manager.to_uppercase());
        rest.is_some_and(|rest| rest.starts_with('_'))
    };
    ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"].contains(&name)
        || WITH_SHIMS.into_iter().chain(["rustup", "volta"]).any(own)
}

/// Whether `manager` starts, for a name, the first program of that name in the folders it lists.
/// Mise does, and lists them for `mise bin-paths`. A `mise.exe` finds a program under one of many
/// endings, so it is none.
pub fn lists_folders(manager: &Path) -> bool {
    manager.file_name() == Some(OsStr::new("mise"))
}

/// The program `name` in the first folder of `folders`, one on each line, that holds one: the rule
/// of [`lists_folders`]. The outer `None` when the list cannot tell: it is empty, a folder is not
/// absolute, or fastgate never opens a place.
pub fn in_folders(folders: &str, name: &str) -> Option<Option<PathBuf>> {
    if folders.is_empty() {
        return None;
    }
    for folder in folders.lines().map(Path::new) {
        if !folder.is_absolute() {
            return None;
        }
        let program = folder.join(name);
        match fs::metadata(fastgate_base::path::resolve_guarded(&program)?) {
            Ok(meta) if meta.is_file() && may_start(&meta) => return Some(Some(program)),
            Ok(_) => {}
            Err(why) if fastgate_base::executable::passed_over(why.kind()) => {}
            Err(_) => return None,
        }
    }
    Some(None)
}

/// Whether anybody may start the file, which is what mise asks.
#[cfg(unix)]
fn may_start(meta: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0
}

#[cfg(windows)]
fn may_start(_: &fs::Metadata) -> bool {
    false
}

/// `which`, which notes in `asked` each manager of [`lists_folders`] it is asked for. The program
/// of such a manager belongs into the key, because another release could follow another rule.
pub fn noting<'a>(
    which: &'a Which<'a>,
    asked: &'a Mutex<BTreeSet<PathBuf>>,
) -> impl Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a {
    |manager, name| {
        if lists_folders(manager) {
            let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
            asked.insert(manager.to_owned());
        }
        which(manager, name)
    }
}

/// What the file that the search path finds for a program is.
pub(super) enum Program {
    /// The program itself.
    Itself,
    /// A version manager's stand-in, and the file the manager starts for it here.
    StandsFor(PathBuf),
    /// A stand-in whose manager starts nothing here, so the search goes on behind it.
    Idle,
}

/// A dot can be part of the requested tool or version, as in py.test or python3.12.
fn program_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    if cfg!(windows)
        && let Some((program, suffix)) = name.rsplit_once('.')
        && ["exe", "cmd", "bat", "com"]
            .iter()
            .any(|ext| suffix.eq_ignore_ascii_case(ext))
    {
        return Some(program);
    }
    Some(name)
}

/// What `path`, which the search in `cwd` along `search` found, is. Without a way to ask, a
/// stand-in is an error, because its version cannot be known.
pub(super) fn classify(
    path: &Path,
    (cwd, search, paths): SearchPlace<'_>,
    which: Option<&Which<'_>>,
) -> Result<Program, Unkeyable> {
    let Some(name) = program_name(path) else {
        return Ok(Program::Itself);
    };
    let Some(manager) = manager(path, name, (cwd, search, paths))? else {
        return Ok(Program::Itself);
    };
    let unknown = |why: &str| {
        refusal(&format!(
            "the version of `{name}` that its version manager starts could not be read ({why})"
        ))
    };
    let which = which.ok_or_else(|| unknown("nothing can ask it"))?;
    let Some(answer) = which(&manager, name).map_err(|why| unknown(&why))? else {
        return Ok(Program::Idle);
    };
    let chosen = PathBuf::from(answer.trim());
    let starts = |chosen: &Path| {
        let resolved = paths.resolve_guarded(chosen);
        resolved.is_some_and(|resolved| paths.is_executable(&resolved))
    };
    if !chosen.is_absolute() || !starts(&chosen) {
        return Err(unknown("its answer names no program"));
    }
    Ok(Program::StandsFor(chosen))
}

/// The version manager behind `path`, or `None` when the file is the program itself. A wrapper
/// that no known manager made is the program itself, and its own content is the input.
fn manager(
    path: &Path,
    name: &str,
    (cwd, search, paths): SearchPlace<'_>,
) -> Result<Option<PathBuf>, Unkeyable> {
    let real = paths
        .canonical(path)
        .ok_or_else(|| refusal("an executable could not be resolved"))?;
    let stem = program_name(&real).unwrap_or_default();
    if name != "mise"
        && let Some(mise) = mise(path, &real, paths)
    {
        return Ok(Some(mise));
    }
    if stem == "volta-shim" {
        return sibling(&real, "volta", paths)
            .or_else(|| sibling(path, "volta", paths))
            .map(Some)
            .ok_or_else(|| absent("volta"));
    }
    if name != "rustup"
        && let Some(rustup) = sibling(&real, "rustup", paths)
        && (stem == "rustup"
            || same_program(&rustup, &real)
                .map_err(|_| refusal("the rustup proxy could not be verified"))?)
    {
        return Ok(Some(rustup));
    }
    let Some(owner) = shims_owner(path) else {
        return Ok(None);
    };
    let program = format!("{}{}", owner.1, std::env::consts::EXE_SUFFIX);
    for candidate in candidates(cwd, search, owner.1)
        .chain(["bin", "libexec"].map(|folder| owner.0.join(folder).join(&program)))
    {
        match paths.inspect_guarded(&candidate) {
            GuardedPath::Safe(resolved) if paths.is_executable(&resolved) => {
                return Ok(Some(candidate));
            }
            GuardedPath::Safe(_) | GuardedPath::Unsearchable => continue,
            GuardedPath::Blocked if passed_by(&candidate) => continue,
            GuardedPath::Blocked => {
                return Err(blocked("a version manager lookup", &candidate));
            }
        }
    }
    Err(absent(owner.1))
}

/// Mise's own program, when `path` is a link that leads to it at `real`: that file, or else a link on
/// the way, is named `mise`. A release that somebody downloaded can keep its own name, and mise makes
/// its stand-ins for the `mise` on the search path, which is then a link.
pub(super) fn mise(path: &Path, real: &Path, paths: &AskedPaths) -> Option<PathBuf> {
    let named = |path: &Path| program_name(path) == Some("mise");
    if named(real) {
        return Some(real.to_owned());
    }
    let next = |link: &PathBuf| Some(link.parent()?.join(paths.link(link)?));
    let links = std::iter::successors(next(&path.to_owned()), next);
    let link = links.take(MAX_LINKS).find(|link| named(link))?;
    let folder = paths.canonical(link.parent()?)?;
    Some(folder.join(link.file_name()?))
}

fn absent(manager: &str) -> Unkeyable {
    refusal(&format!("the version manager `{manager}` was not found"))
}

/// The folder and the name of the manager whose `shims` folder holds `path`.
fn shims_owner(path: &Path) -> Option<(&Path, &'static str)> {
    let shims = path.parent().filter(|folder| folder.ends_with("shims"))?;
    let home = shims.parent()?;
    let named = home.file_name()?.to_str()?.trim_start_matches('.');
    let name = WITH_SHIMS.into_iter().find(|name| *name == named)?;
    Some((home, name))
}

fn sibling(path: &Path, name: &str, paths: &AskedPaths) -> Option<PathBuf> {
    let program = path.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let resolved = paths.resolve_guarded(&program)?;
    paths.is_executable(&resolved).then_some(program)
}

/// Whether two files in rustup's folder are one program: rustup installs each stand-in as a link
/// to itself, or as a copy where the system makes no link.
fn same_program(left: &Path, right: &Path) -> std::io::Result<bool> {
    use fastgate_base::fs::file::id_following;
    use std::io::Read;

    let bytes = fs::metadata(left)?.len();
    if bytes != fs::metadata(right)?.len() {
        return Ok(false);
    }
    if id_following(left)? == id_following(right)? {
        return Ok(true);
    }
    // A copied proxy has a different file ID. Compare in bounded chunks.
    let mut a = fs::File::open(left)?;
    let mut b = fs::File::open(right)?;
    let (mut one, mut two) = ([0; 8192], [0; 8192]);
    loop {
        let n = a.read(&mut one)?;
        if n == 0 {
            return b.read(&mut two).map(|n| n == 0);
        }
        b.read_exact(&mut two[..n])?;
        if one[..n] != two[..n] {
            return Ok(false);
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn mise_is_known_by_its_file_and_by_a_link_that_leads_there() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    for folder in ["bin", "opt", "shims"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let at = |path: &str| root.join(path);
    for file in ["opt/mise-2026-linux-x64", "opt/mise", "opt/node"] {
        fs::write(at(file), "").unwrap();
    }
    symlink("../opt/mise-2026-linux-x64", at("bin/mise")).unwrap();
    for (link, to) in [
        ("shims/by-link", "../bin/mise"),
        ("shims/by-file", "../opt/mise"),
        ("shims/by-neither", "../opt/mise-2026-linux-x64"),
        ("shims/other", "../opt/node"),
    ] {
        symlink(to, at(link)).unwrap();
    }
    let asked = AskedPaths::default();
    let place = (&*root, OsStr::new(""), &asked);
    let found = |path: &str, name| manager(&at(path), name, place).unwrap();
    assert_eq!(found("shims/by-link", "node"), Some(at("bin/mise")));
    assert_eq!(found("shims/by-file", "node"), Some(at("opt/mise")));
    for (itself, name) in [
        ("shims/by-neither", "node"),
        ("shims/other", "node"),
        ("bin/mise", "mise"),
    ] {
        assert_eq!(found(itself, name), None, "{itself}");
    }
}

#[cfg(all(test, unix))]
#[test]
fn program_resolution_checks_equal_sized_rustup_neighbors() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let rustup = dir.path().join("rustup");
    let cargo = dir.path().join("cargo");
    fs::write(&rustup, b"one").unwrap();
    fs::set_permissions(&rustup, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&cargo, b"two").unwrap();
    let chosen = || {
        let place = (dir.path(), OsStr::new(""), &AskedPaths::default());
        manager(&cargo, "cargo", place).unwrap()
    };
    assert!(chosen().is_none());
    fs::copy(&rustup, &cargo).unwrap();
    assert_eq!(chosen().as_ref(), Some(&rustup));
    fs::remove_file(&cargo).unwrap();
    fs::hard_link(&rustup, &cargo).unwrap();
    assert_eq!(chosen().as_ref(), Some(&rustup));
}
