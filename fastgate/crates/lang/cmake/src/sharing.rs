//! Compiled C and C++ files that the worktrees of a project share, through fastgate's own store.
//!
//! CMake starts each compiler through `fastgate __compile` ([`compile`]), which takes an object
//! from the store when an earlier compile read files with the same bytes. A worktree finds what
//! another one compiled only when every path looks the same in both. So such a build gets its
//! source folder through a link beside it, and each path from the build to a source is
//! `../fastgate-checkout/…` in every worktree ([`paths`]).

pub(crate) mod compile;
#[cfg(unix)]
pub(crate) mod kept;
#[cfg(unix)]
pub(crate) mod link;
pub(crate) mod paths;
#[cfg(unix)]
pub(crate) mod store;

use crate::folder::Folder;
use crate::project::{COMPILERS, Project, compiler};
use compile::Settings;
use fastgate_base::executable::relative_entry;
use fastgate_base::fs::atomic;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Raised when a build folder made by an older fastgate cannot go on with this one, or when the
/// store's keys or records change their meaning.
const FORMAT: u32 = 2;

/// Whether the target's compiles are shared. A launcher that the project, its
/// settings or the environment names is the user's choice, so it stays the only one.
///
/// Not on Windows: a link there needs a right that most accounts lack, and no Microsoft compiler
/// was tested.
pub(crate) fn wanted(
    project: &Project<'_>,
    root: &Path,
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> bool {
    // A compiler finds the programs it runs from the folder the build starts it in, so with a
    // relative entry of `PATH` no identity can name them.
    let relative = env("PATH").is_some_and(|search| relative_entry(OsStr::new(&search)));
    cfg!(unix) && project.share && !relative && !own_launcher(project, root, cwd, env)
}

fn own_launcher(
    project: &Project<'_>,
    root: &Path,
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let named = COMPILERS.iter().any(|(language, ..)| {
        ["COMPILER", "LINKER"].iter().any(|tool| {
            let name = format!("CMAKE_{language}_{tool}_LAUNCHER");
            project.entry(&name).is_some() || env(&name).is_some()
        })
    });
    let wraps = |program: PathBuf| {
        let real = fastgate_base::path::canonical(&program).unwrap_or(program);
        let name = real.file_stem().unwrap_or_default().to_string_lossy();
        ["ccache", "sccache", "distcc", "icecc"].contains(&&*name)
    };
    let mut compilers = COMPILERS
        .iter()
        .filter_map(|row| compiler(project, *row, cwd, env));
    // A settings file that cannot be found may name one too.
    let in_files = || {
        let Ok(mut files) = project.settings_files(root, env) else {
            return true;
        };
        files.push(project.source(root).join("CMakeLists.txt"));
        files.iter().any(|file| {
            let text = fs::read(file).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            text.contains("COMPILER_LAUNCHER") || text.contains("LINKER_LAUNCHER")
        })
    };
    named || compilers.any(wraps) || in_files()
}

/// What sharing adds to what a build rests on.
pub(crate) fn identity() -> String {
    format!("{FORMAT} own store")
}

/// The folder of the project's compiled files.
pub(crate) struct Sharing {
    objects: PathBuf,
}

/// One compiler of a build: the path CMake starts it with, and what tells it from every other.
/// A compiler of the build, by the path CMake starts it with, and what tells it from every other.
/// `linker` tells the linker it runs from every other, when the build could name that linker.
pub(crate) struct Compiler {
    pub program: String,
    pub identity: String,
    pub linker: Option<String>,
}

/// What a driver said of the linker it runs, asked with `-Wl,--version`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LinkerSaid {
    /// The linker's line of its version.
    pub version: String,
    /// The names the driver finds that linker by.
    pub names: &'static [&'static str],
    /// The program GCC's `collect2` said it ran, when it said one.
    pub ran: Option<String>,
}

/// The linker that `said` names. `None` for one of a kind fastgate does not know, whose links
/// run alone.
pub(crate) fn linker_said(said: &str) -> Option<LinkerSaid> {
    let kind = |line: &str| -> Option<&'static [&'static str]> {
        if line.starts_with("GNU ld ") {
            Some(&["ld", "ld.bfd"])
        } else if line.starts_with("GNU gold ") {
            Some(&["ld.gold"])
        } else if line.contains("LLD ") && line.ends_with("(compatible with GNU linkers)") {
            Some(&["ld.lld"])
        } else if line.starts_with("mold ") {
            Some(&["ld.mold", "mold"])
        } else {
            None
        }
    };
    let lines = said.lines().map(str::trim);
    let (version, names) = lines
        .clone()
        .find_map(|line| kind(line).map(|names| (line.to_owned(), names)))?;
    let ran = lines.into_iter().find_map(|line| {
        let first = line.split(' ').next()?;
        let named = Path::new(first).is_absolute() && line.contains(" --version");
        named.then(|| first.to_owned())
    });
    Some(LinkerSaid {
        version,
        names,
        ran,
    })
}

impl Sharing {
    /// `all` is the project's folder of builds. `None` when its path has a sign that CMake or a
    /// build tool splits or marks in a way of its own.
    pub(crate) fn find(all: &Path) -> Option<Self> {
        let objects = all.join(crate::folder::OBJECTS);
        let text = objects.to_str();
        let plain =
            text.is_some_and(|text| !text.contains([' ', '\t', '\\', '"', ';', ':', '#', '$']));
        plain.then_some(Self { objects })
    }

    /// Makes the links of a build folder: to the checkout at `root`, and to this fastgate, so an
    /// update of fastgate changes no rule of the build.
    pub(crate) fn prepare(&self, folder: &Folder, root: &Path) -> Result<(), String> {
        let own = std::env::current_exe().map_err(|why| format!("fastgate's own path: {why}"))?;
        link(root, &folder.checkout())?;
        link(&own, &folder.fastgate())
    }

    /// The variables that make CMake start its compilers through fastgate. A launcher the project
    /// sets in its own files wins over them, as CMake's manual says.
    pub(crate) fn launchers(folder: &Folder) -> Vec<(String, String)> {
        let launcher = |command: &str| {
            let words = [
                folder.fastgate().display().to_string(),
                command.to_owned(),
                folder.settings().display().to_string(),
            ];
            words.join(";")
        };
        let mut all = Vec::new();
        for (language, ..) in COMPILERS {
            let compiles = format!("CMAKE_{language}_COMPILER_LAUNCHER");
            all.push((compiles, launcher(compile::COMPILE)));
            all.push((
                format!("CMAKE_{language}_LINKER_LAUNCHER"),
                launcher(compile::LINK_CALL),
            ));
        }
        all
    }

    /// Writes what `fastgate __compile` needs for the next build, and keeps the store in shape.
    pub(crate) fn start(
        &self,
        folder: &Folder,
        root: &Path,
        compilers: &[Compiler],
    ) -> Result<(), String> {
        let written = |why: Box<fastgate_diag::Diagnostic>| why.cause;
        // Its time says when a build last used the store.
        atomic::write_unflushed(&self.objects.join(crate::folder::USED), b"").map_err(written)?;
        let log = folder.compiles();
        fs::write(&log, b"").map_err(|why| format!("{}: {why}", log.display()))?;
        let settings = Settings {
            store: self.objects.clone(),
            checkout: root.to_owned(),
            compilers: compilers
                .iter()
                .map(|tool| (tool.program.clone(), tool.identity.clone()))
                .collect(),
            linkers: compilers
                .iter()
                .filter_map(|tool| Some((tool.program.clone(), tool.linker.clone()?)))
                .collect(),
            log,
        };
        let bytes = serde_json::to_vec(&settings).map_err(|why| why.to_string())?;
        atomic::write_unflushed(&folder.settings(), &bytes).map_err(written)
    }

    /// Makes the store, empties it when it grew past its size, and folds in the hashes the last
    /// builds added. Gives its folder.
    pub(crate) fn store(&self) -> Result<&Path, String> {
        self.settle().map(|()| self.objects.as_path())
    }

    #[cfg(unix)]
    fn settle(&self) -> Result<(), String> {
        let failed = |why: std::io::Error| format!("{}: {why}", self.objects.display());
        if crate::folder::upkeep::bytes(&self.objects) > store::MOST_ON_DISK {
            let away = self
                .objects
                .with_extension(format!("old.{}", std::process::id()));
            fs::rename(&self.objects, &away).map_err(failed)?;
            fs::remove_dir_all(&away).map_err(failed)?;
        }
        let store = store::Store::at(self.objects.clone());
        store.make().map_err(failed)?;
        store::index::fold(store.dir()).map_err(failed)
    }

    #[cfg(not(unix))]
    fn settle(&self) -> Result<(), String> {
        Err("no store on this system".to_owned())
    }
}

/// What tells one compiler from every other: the bytes of the program, of each program it says it
/// runs, and what it says of its version. `said` holds what it printed for `--version` and for
/// each `-print-prog-name`; `search` finds a program by its bare name.
#[cfg(unix)]
pub(crate) fn compiler_identity(
    objects: &Path,
    program: &Path,
    said: &[String],
    search: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut index = store::index::Index::load(objects);
    let moment = store::clock::now(&objects.join("tmp")).map_err(|why| why.to_string())?;
    let mut hash = |path: &Path| {
        let real = fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_owned());
        let hashed = index.hash(&real, moment).map(|(hash, _)| store::hex(&hash));
        hashed.map_err(|why| format!("{}: {why}", real.display()))
    };
    let mut parts = vec![format!("{FORMAT}"), hash(program)?];
    for line in said {
        parts.push(line.clone());
        let name = line.trim();
        let found = match Path::new(name).is_absolute() {
            true => Some(PathBuf::from(name)).filter(|path| path.is_file()),
            false => search(name),
        };
        parts.extend(found.map(|path| hash(&path)).transpose()?);
    }
    index.keep(objects);
    Ok(store::hex(&Sha256::digest(parts.join("\0"))))
}

#[cfg(not(unix))]
pub(crate) fn compiler_identity(
    _: &Path,
    _: &Path,
    _: &[String],
    _: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<String, String> {
    Err("no store on this system".to_owned())
}

/// What the calls of one build noted, in one line: how many objects and programs came from the
/// store, how many were made and kept, and why the first one that was not kept was not.
pub(crate) fn counted(log: &Path) -> Option<String> {
    let text = fs::read_to_string(log).ok()?;
    let mut counts = BTreeMap::new();
    let mut first = BTreeMap::new();
    for line in text.lines() {
        let (how, why) = line.split_once(": ").unwrap_or((line, ""));
        *counts.entry(how).or_insert(0) += 1;
        first.entry(how).or_insert(why);
    }
    let count = |how: &str| counts.get(how).copied().unwrap_or(0);
    let mut parts = Vec::new();
    for (kind, prefix, made) in [("compiles", "", "compiled"), ("links", "link ", "linked")] {
        let hows =
            ["hit", "kept", "compiled", "alone", "failed"].map(|how| format!("{prefix}{how}"));
        if hows.iter().all(|how| count(how) == 0) {
            continue;
        }
        let mut part = format!(
            "{kind}: {} from the store, {} {made} and kept, {} {made} and not kept, {} without the store, {} failed",
            count(&hows[0]),
            count(&hows[1]),
            count(&hows[2]),
            count(&hows[3]),
            count(&hows[4])
        );
        for (how, word) in [(&hows[2], made), (&hows[3], "alone")] {
            if let Some(why) = first.get(how.as_str()) {
                part.push_str(&format!("; first {word}: {why}"));
            }
        }
        parts.push(part);
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Writes `bytes` at `to` as a file of its own: beside it first, then renamed over it, so a link
/// or a hard link at `to` is replaced and never written through, and a reader never sees half.
pub(crate) fn replace(to: &Path, bytes: &[u8]) -> std::io::Result<()> {
    replace_then(to, bytes, |_| Ok(()))
}

/// As [`replace`], with `ready` done to the new file before it takes the place.
pub(crate) fn replace_then(
    to: &Path,
    bytes: &[u8],
    ready: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let temp = to.with_file_name(format!(".{name}.{}", unique()));
    let written = fs::write(&temp, bytes).and_then(|()| ready(&temp));
    written
        .and_then(|()| fs::rename(&temp, to))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
}

/// A name no other process or call of this one uses.
pub(crate) fn unique() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}.{n}", std::process::id())
}

/// Puts a link to `to` at `at`, in place of an earlier one.
#[cfg(unix)]
fn link(to: &Path, at: &Path) -> Result<(), String> {
    let failed = |why: std::io::Error| format!("{}: {why}", at.display());
    if fs::read_link(at).is_ok_and(|now| now == to) {
        return Ok(());
    }
    match fs::remove_file(at) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => return Err(failed(why)),
        _ => {}
    }
    std::os::unix::fs::symlink(to, at).map_err(failed)
}

#[cfg(not(unix))]
fn link(_: &Path, at: &Path) -> Result<(), String> {
    Err(format!("{}: no link is made on this system", at.display()))
}

#[cfg(all(test, unix))]
mod tests;
