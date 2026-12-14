//! Compiled C and C++ files that the worktrees of a project share, through ccache.
//!
//! CMake starts each compiler through `fastgate __compile` ([`compile`]), which asks ccache first.
//! A worktree finds what another one compiled only when every path looks the same in both. So such a
//! build gets its source folder through a link beside it, and each path from the build to a source
//! is `../fastgate-checkout/…` in every worktree ([`paths`]).
//!
//! fastgate uses its own pinned ccache alone, with its own settings, so every machine runs the one
//! version and the one mode that were tested.

pub(crate) mod compile;
pub(crate) mod paths;

use crate::folder::Folder;
use crate::project::{COMPILERS, Project, compiler};
use compile::Settings;
use fastgate_base::fs::atomic;
use fastgate_run::pinned::{Archive, Found, Tool};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// How ccache finds what an object was made from: from the preprocessed text, each time.
///
/// Its faster ways, the direct mode and the depend mode, look only at the headers the last compile
/// read. They miss a new header that hides one of those, so they can give a wrong object.
/// - Comments count, because a compiler reads some, such as `// fallthrough`.
/// - The folder of the build does not count. With `-g` an object names the one it was made in.
pub(crate) const MODE: [(&str, &str); 3] = [
    ("CCACHE_NODIRECT", "1"),
    ("CCACHE_COMMENTS", "1"),
    ("CCACHE_NOHASHDIR", "1"),
];

/// The most a project's compiled files take on disk. ccache removes the ones used longest ago.
pub(crate) const MOST_ON_DISK: &str = "5G";

/// Raised when a build folder made by an older fastgate cannot go on with this one.
const FORMAT: u32 = 1;

/// ccache is licensed under GPL-3.0-or-later. fastgate starts it as a program of its own.
pub(crate) static CCACHE: Tool = Tool {
    name: "ccache",
    version: "4.14.4",
    files: &[
        Archive {
            os: "linux",
            arch: &["x86_64"],
            url: "https://github.com/ccache/ccache/releases/download/v4.14.4/ccache-4.14.4-linux-x86_64-musl-static.tar.gz",
            sha256: "0bc8e7d2f7f23a9c31d824955d51e6b61eb4ffbe32ae2615696769d87c3a07a2",
            program: "ccache",
        },
        Archive {
            os: "linux",
            arch: &["aarch64"],
            url: "https://github.com/ccache/ccache/releases/download/v4.14.4/ccache-4.14.4-linux-aarch64-musl-static.tar.gz",
            sha256: "9d0232495e07dc10ba498b33a3650db339b8970ed022f254af6d8270250be490",
            program: "ccache",
        },
        Archive {
            os: "macos",
            arch: &["x86_64", "aarch64"],
            url: "https://github.com/ccache/ccache/releases/download/v4.14.4/ccache-4.14.4-darwin.tar.gz",
            sha256: "de1429cbcd37d761c5b01153aa99f6f7df7b9a6796d0bd6661bea72782954c72",
            program: "ccache",
        },
        Archive {
            os: "windows",
            arch: &["x86_64"],
            url: "https://github.com/ccache/ccache/releases/download/v4.14.4/ccache-4.14.4-windows-x86_64.zip",
            sha256: "e3084bd3660319dd27d561edb95e33a926b11ca1617985ea50ed8a2ec24fe80e",
            program: "ccache.exe",
        },
        Archive {
            os: "windows",
            arch: &["aarch64"],
            url: "https://github.com/ccache/ccache/releases/download/v4.14.4/ccache-4.14.4-windows-aarch64.zip",
            sha256: "e69a95ddc9772eb14dda60fd1e0cbb7b4b16f8a92f130654139f7f3edebc2b15",
            program: "ccache.exe",
        },
    ],
};

/// Whether the target's compiles are shared when ccache is there. A launcher that the project, its
/// settings or the environment names is the user's choice, so it stays the only one.
///
/// Not on Windows: a link there needs a right that most accounts lack, and no Microsoft compiler
/// was tested.
pub(crate) fn wanted(
    project: &Project<'_>,
    root: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> bool {
    cfg!(unix) && project.share && CCACHE.here().is_some() && !own_launcher(project, root, env)
}

fn own_launcher(project: &Project<'_>, root: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let named = COMPILERS.iter().any(|(language, ..)| {
        let name = format!("CMAKE_{language}_COMPILER_LAUNCHER");
        project.entry(&name).is_some() || env(&name).is_some()
    });
    let wraps = |program: PathBuf| {
        let real = fastgate_base::path::canonical(&program).unwrap_or(program);
        let name = real.file_stem().unwrap_or_default().to_string_lossy();
        ["ccache", "sccache", "distcc", "icecc"].contains(&&*name)
    };
    let mut compilers = COMPILERS
        .iter()
        .filter_map(|row| compiler(project, *row, env));
    // A settings file that cannot be found may name one too.
    let in_files = || {
        let Ok(mut files) = project.settings_files(root, env) else {
            return true;
        };
        files.push(project.source(root).join("CMakeLists.txt"));
        files.iter().any(|file| {
            let text = fs::read(file).unwrap_or_default();
            String::from_utf8_lossy(&text).contains("COMPILER_LAUNCHER")
        })
    };
    named || compilers.any(wraps) || in_files()
}

/// What sharing adds to what a build rests on.
pub(crate) fn identity() -> String {
    let sum = CCACHE.here().map_or("none", |file| file.sha256);
    format!("{FORMAT} ccache {} {sum} {MODE:?}", CCACHE.version)
}

/// The ccache of this run, and the folder of the project's compiled files.
pub(crate) struct Sharing {
    ccache: PathBuf,
    objects: PathBuf,
}

impl Sharing {
    /// `all` is the project's folder of builds. Without ccache there is no sharing, and the second
    /// value is the one line the run says about it.
    pub(crate) fn find(tools: &Path, all: &Path) -> (Option<Self>, Option<String>) {
        let (ccache, said) = match CCACHE.get(tools) {
            Found::Ready(program) => (program, None),
            Found::Fetched(program) => {
                let said = format!(
                    "fetched ccache {} once into {}, so worktrees share compiled C and C++ files \
                     (turn it off with `share-compiles = false`)",
                    CCACHE.version,
                    tools.display()
                );
                (program, Some(said))
            }
            Found::Missing(why) => {
                let said = |why| {
                    format!(
                        "C and C++ files are compiled without ccache, so worktrees share none: \
                         {why}. fastgate tries again in a day"
                    )
                };
                return (None, why.map(said));
            }
        };
        let objects = all.join(crate::folder::OBJECTS);
        // CMake, Make and ccache each split or mark such a path in a way of their own.
        let plain = |path: &Path| {
            let text = path.to_str();
            text.is_some_and(|text| !text.contains([' ', '\t', '\\', '"', ';', ':', '#', '$']))
        };
        let usable = plain(&ccache) && plain(&objects);
        (usable.then_some(Self { ccache, objects }), said)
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
        let words = [
            folder.fastgate().display().to_string(),
            compile::COMPILE.to_owned(),
            folder.settings().display().to_string(),
        ];
        let words = words.join(";");
        let names = COMPILERS.map(|(language, ..)| format!("CMAKE_{language}_COMPILER_LAUNCHER"));
        names.map(|name| (name, words.clone())).into()
    }

    /// Writes what `fastgate __compile` needs for the next build. `compilers` tells the compilers
    /// of this build from all others.
    pub(crate) fn start(
        &self,
        folder: &Folder,
        root: &Path,
        compilers: &[String],
    ) -> Result<(), String> {
        let written = |why: Box<fastgate_diag::Diagnostic>| why.cause;
        fs::create_dir_all(&self.objects)
            .map_err(|why| format!("{}: {why}", self.objects.display()))?;
        // Its time says when a build last used the folder.
        atomic::write_unflushed(&self.objects.join(crate::folder::USED), b"").map_err(written)?;
        let digest = Sha256::digest(format!("{FORMAT} {compilers:?}"));
        let settings = Settings {
            ccache: self.ccache.clone(),
            objects: self.objects.join("files"),
            namespace: format!("fastgate-{}", fastgate_base::hex::encode(&digest[..12])),
            checkout: root.to_owned(),
        };
        // ccache reads this file in place of the user's, and it sets nothing.
        atomic::write_unflushed(&folder.config(), b"").map_err(written)?;
        let bytes = serde_json::to_vec(&settings).map_err(|why| why.to_string())?;
        atomic::write_unflushed(&folder.settings(), &bytes).map_err(written)
    }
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
