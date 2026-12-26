//! What the target says of its project, and what its configure call reads beside the project's own
//! files: the tools, the settings files and the environment.

use crate::asked::Promise;
use fastgate_base::executable::which;
use fastgate_run::process::Launcher;
use fastgate_workspace::config::{CDataReaders, Run, Suite, SuiteTool};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The files that hold a project's presets, beside its top `CMakeLists.txt`.
const PRESETS: [&str; 2] = ["CMakePresets.json", "CMakeUserPresets.json"];
/// The names by which CMake finds a project's description.
pub(crate) const SETTINGS: [&str; 3] = ["CMakeLists.txt", PRESETS[0], PRESETS[1]];

/// The C and C++ compilers: CMake's name for the language, the variable that names its compiler,
/// and the programs CMake looks for without one, in CMake's order.
pub(crate) const COMPILERS: [(&str, &str, &[&str]); 2] = [
    ("C", "CC", &["cc", "gcc", "cl", "clang"]),
    ("CXX", "CXX", &["c++", "CC", "g++", "cl", "clang++"]),
];

/// The variables a configure call or a compiler reads, beside every `CMAKE_*` and every
/// `<package>_ROOT`.
const READ: [&str; 21] = [
    "ASM",
    "ASMFLAGS",
    "CC",
    "CFLAGS",
    "CPATH",
    "CPLUS_INCLUDE_PATH",
    "CUDACXX",
    "CUDAFLAGS",
    "CXX",
    "CXXFLAGS",
    "C_INCLUDE_PATH",
    "FC",
    "FFLAGS",
    "INCLUDE",
    "LDFLAGS",
    "LIB",
    "LIBRARY_PATH",
    "MACOSX_DEPLOYMENT_TARGET",
    "PKG_CONFIG_PATH",
    "SDKROOT",
    "SOURCE_DATE_EPOCH",
];

pub(crate) struct Project<'a> {
    pub source: &'a str,
    pub preset: Option<&'a str>,
    pub build_type: Option<&'a str>,
    /// Words of the configure call.
    pub words: &'a [String],
    /// What the programs that the configure call starts read, when the config says it.
    pub promise: Option<Promise>,
    /// Globs declared in `configure-reads`, whose matching files count as build-read.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub configure_reads: &'a [String],
    /// Declared `data-readers` on this CMake test group.
    pub data_readers: Option<&'a CDataReaders>,
    /// Worktrees may share what the compilers made.
    pub share: bool,
}

impl<'a> Project<'a> {
    pub(crate) fn of(suite: &'a Suite) -> Option<Self> {
        let SuiteTool::Cmake {
            source,
            preset,
            build_type,
            configure,
            configure_reads,
            configure_looks,
            share_compiles,
            data_readers,
        } = &suite.tool
        else {
            return None;
        };
        Some(Self {
            source,
            preset: preset.as_deref(),
            build_type: build_type.as_deref(),
            words: configure,
            promise: Promise::of(configure_reads, configure_looks),
            configure_reads,
            data_readers: data_readers.as_ref(),
            share: *share_compiles,
        })
    }

    /// The folder of the top `CMakeLists.txt`.
    pub(crate) fn source(&self, root: &Path) -> PathBuf {
        match self.source {
            "." => root.to_owned(),
            below => root.join(below),
        }
    }

    /// The value the configure call's words give the cache entry `name`. The last one wins, as in
    /// CMake.
    pub(crate) fn entry(&self, name: &str) -> Option<&'a str> {
        let mut found = None;
        let mut after = "";
        for word in self.words {
            let given = if after == "-D" {
                Some(word.as_str())
            } else {
                word.strip_prefix("-D")
            };
            if let Some((key, value)) = given.and_then(|given| given.split_once('='))
                && key.split(':').next() == Some(name)
            {
                found = Some(value);
            }
            after = word;
        }
        found
    }

    /// The value of the option `flag`, in its own word or joined to the flag.
    fn option(&self, flag: &str) -> Option<&'a str> {
        let mut words = self.words.iter();
        let mut found = None;
        while let Some(word) = words.next() {
            if word == flag {
                found = words.next().map(String::as_str);
            } else if let Some(joined) = word.strip_prefix(flag)
                && !joined.is_empty()
            {
                found = Some(joined.trim_start_matches('='));
            }
        }
        found
    }

    /// The generator the configure call is given. Without one named, Ninja when it is installed,
    /// because its look at an unchanged build is the fastest. A preset may name its own. `cwd` is
    /// the folder CMake starts in.
    pub(crate) fn generator(
        &self,
        cwd: &Path,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Option<&'a str> {
        let named = self.option("-G").is_some() || env("CMAKE_GENERATOR").is_some();
        let installed = || found(&["ninja"], cwd, env).is_some();
        (!named && self.preset.is_none() && installed()).then_some("Ninja")
    }

    /// The settings files the words, the environment and the preset name. They can change what a
    /// first configure settles for good, such as the compiler. An error names one that cannot be
    /// found, so nothing can tell when it changed.
    pub(crate) fn settings_files(
        &self,
        root: &Path,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Vec<PathBuf>, String> {
        let source = self.source(root);
        let toolchain = self
            .entry("CMAKE_TOOLCHAIN_FILE")
            .or_else(|| self.option("--toolchain"))
            .map(str::to_owned)
            .or_else(|| env("CMAKE_TOOLCHAIN_FILE"));
        let script = self.option("-C").map(str::to_owned);
        let mut files = Vec::new();
        for name in [toolchain, script].into_iter().flatten() {
            let places = [root.join(&name), source.join(&name)];
            let file = places.into_iter().find(|path| path.is_file());
            files.push(file.ok_or_else(|| format!("the settings file {name} was not found"))?);
        }
        if self.preset.is_some() {
            for name in PRESETS {
                presets(&source.join(name), &mut files)?;
            }
        }
        Ok(files)
    }
}

/// Adds the presets file at `path` and every file it includes, when it is there.
fn presets(path: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    if !path.is_file() || files.iter().any(|file| file == path) {
        return Ok(());
    }
    files.push(path.to_owned());
    let unread = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    let text = std::fs::read(path).map_err(|why| unread(&why))?;
    let json: Value = serde_json::from_slice(&text).map_err(|why| unread(&why))?;
    for name in json["include"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap_or_default();
        if name.contains('$') {
            return Err(unread(&format!("it includes {name}, whose place varies")));
        }
        presets(&path.with_file_name("").join(name), files)?;
    }
    Ok(())
}

/// The folder CMake starts in: the target's own, else the project's root.
pub(crate) fn start<'a>(run: &'a Run, root: &'a Path) -> &'a Path {
    run.cwd.as_deref().unwrap_or(root)
}

/// The first of `names` that can run, from the target's `PATH`. CMake looks from `cwd`, the folder
/// it starts in, so a relative entry of `PATH` leads from there.
pub(crate) fn found(
    names: &[&str],
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    let search = env("PATH").unwrap_or_default();
    names
        .iter()
        .find_map(|name| which(cwd, OsStr::new(&search), name))
}

/// The compiler a configure call that starts in `cwd` takes for one row of [`COMPILERS`]: the one
/// the words or the variable name, else the first one installed.
pub(crate) fn compiler(
    project: &Project<'_>,
    (language, variable, usual): (&str, &str, &[&str]),
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    let named = project
        .entry(&format!("CMAKE_{language}_COMPILER"))
        .map(str::to_owned)
        .or_else(|| env(variable).filter(|value| !value.trim().is_empty()));
    match named {
        // The variable may hold the compiler's arguments too.
        Some(named) if found(&[&named], cwd, env).is_some() => found(&[&named], cwd, env),
        Some(named) => found(&[named.split(' ').next().unwrap_or_default()], cwd, env),
        None => found(usual, cwd, env),
    }
}

/// The variables of `env` that a configure call or a compiler reads. How wide a build may run is
/// left out, because it changes no result.
pub(crate) fn read_env(
    env: impl Iterator<Item = (String, String)>,
) -> impl Iterator<Item = (String, String)> {
    env.filter(|(name, _)| {
        let named = READ.contains(&name.as_str());
        let width = name == "CMAKE_BUILD_PARALLEL_LEVEL";
        let shaped = name.starts_with("CMAKE_") || name.ends_with("_ROOT");
        (named || shaped) && !width && !name.starts_with("FASTGATE_")
    })
}

/// The environment the target's children run with, as its launcher gives it to them: strict mode
/// and the tidied `PATH` included, so the build reads what the key read. A variable that is not
/// UTF-8 is left out; the key keeps no pass of a target that has one.
pub(crate) fn environment(launcher: &Launcher) -> BTreeMap<String, String> {
    let all = launcher.tool_environment(|_| true).into_iter();
    all.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

#[cfg(all(test, unix))]
mod tests;
