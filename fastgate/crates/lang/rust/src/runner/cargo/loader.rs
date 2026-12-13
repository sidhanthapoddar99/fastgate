//! The variable that tells a test binary where its shared libraries are, as `cargo test` sets it:
//! the profile's own folder, the folders of shared Rust crates, those a build script put shared
//! libraries in, and Rust's runtime when a binary loads it.
//!
//! A binary that starts before its build ends gets the folders known by then. Cargo reports what a
//! binary needs before the binary itself, so every folder here holds a shared library: one more
//! folder per test binary or static library would make each early binary differ from the built one.

use crate::runner::incomplete;
use fastgate_run::contract::RunCtx;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Default, Clone)]
pub(super) struct Libraries {
    /// The folders build scripts named for the linker.
    linked: BTreeSet<PathBuf>,
    /// The folders of crates built as shared libraries.
    crates: BTreeSet<PathBuf>,
}

impl Libraries {
    /// Takes the files of a crate that Cargo built as a shared library.
    pub(super) fn add_crate(&mut self, files: &[PathBuf]) {
        let folders = files.iter().filter_map(|file| file.parent());
        self.crates.extend(folders.map(Path::to_owned));
    }

    /// Takes the search paths a build script printed, each with or without its kind.
    pub(super) fn add_linked<'p>(&mut self, paths: impl Iterator<Item = &'p str>) {
        const KINDS: [&str; 5] = ["native", "dependency", "crate", "framework", "all"];
        self.linked.extend(paths.filter_map(|path| {
            let path = match path.split_once('=') {
                Some((kind, path)) if KINDS.contains(&kind) => path,
                _ => path,
            };
            Path::new(path).is_absolute().then(|| PathBuf::from(path))
        }));
    }

    /// Whether a binary may load Rust's own shared runtime, as every shared crate does.
    pub(super) fn need_runtime(&self) -> bool {
        !self.crates.is_empty()
    }

    /// The loader variable of every binary built in `profiles`, empty when there is none.
    pub(super) fn env(
        self,
        ctx: &RunCtx<'_>,
        profiles: &BTreeSet<PathBuf>,
        runtime: Option<PathBuf>,
    ) -> fastgate_diag::Result<Vec<(String, String)>> {
        let mut paths = self.folders(profiles);
        paths.extend(runtime);
        variable(ctx, paths)
    }

    fn folders(self, profiles: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let mut paths = profiles.clone();
        paths.extend(profiles.iter().map(|profile| profile.join("deps")));
        paths.extend(self.crates);
        // Cargo takes a build script's folder only from its own output. Both sides are resolved, so
        // a link under the output cannot bring in a folder outside it.
        let approved: Vec<_> = profiles
            .iter()
            .filter_map(|path| fastgate_base::path::canonical(path).ok())
            .collect();
        paths.extend(
            self.linked
                .into_iter()
                .filter_map(|path| fastgate_base::path::canonical(path).ok())
                .filter(|path| approved.iter().any(|root| path.starts_with(root)))
                .filter(|path| holds_library(path)),
        );
        paths
    }
}

/// The profile's folder, such as `target/debug`, for the folder of an executable: the profile's
/// own, its `deps` or `examples`, or a unit's `build/<package>/<hash>/out`.
pub(super) fn profile(dir: &Path) -> &Path {
    let named = |path: &Path, name: &str| path.file_name().is_some_and(|last| last == name);
    let build = dir.ancestors().nth(3).filter(|build| named(build, "build"));
    let parent = match build {
        Some(build) if named(dir, "out") => build.parent(),
        _ if named(dir, "deps") || named(dir, "examples") => dir.parent(),
        _ => None,
    };
    parent.unwrap_or(dir)
}

/// Whether the folder holds a shared library. One that cannot be read counts as holding one.
fn holds_library(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        [".so", ".dylib", ".dll"]
            .iter()
            .any(|end| name.ends_with(end))
            || name.contains(".so.")
    })
}

/// The variable over `paths`, before the folders the target's own setting names.
fn variable(
    ctx: &RunCtx<'_>,
    paths: BTreeSet<PathBuf>,
) -> fastgate_diag::Result<Vec<(String, String)>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let key = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let previous = ctx
        .launcher
        .configured_environment(key)
        .map(Into::into)
        .or_else(|| {
            (!ctx.launcher.is_isolated())
                .then(|| std::env::var_os(key))
                .flatten()
        });
    let combined = std::env::join_paths(
        paths.into_iter().chain(
            previous
                .as_ref()
                .into_iter()
                .flat_map(std::env::split_paths),
        ),
    )
    .map_err(|why| incomplete(ctx, format!("Cargo's loader paths are not usable: {why}")))?;
    let value = combined
        .into_string()
        .map_err(|_| incomplete(ctx, "Cargo's loader paths are not UTF-8"))?;
    Ok(vec![(key.to_owned(), value)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_cargo_puts_an_executable_names_its_profile() {
        for dir in ["", "deps", "examples", "build/app/0a1b/out"] {
            let dir = Path::new("/w/target/debug").join(dir);
            assert_eq!(profile(&dir), Path::new("/w/target/debug"), "{dir:?}");
        }
        assert_eq!(profile(Path::new("/w/out")), Path::new("/w/out"));
    }

    #[test]
    fn only_folders_that_hold_a_shared_library_join_the_profiles() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap().join("debug");
        let folder = |name: &str, file: &str| {
            let folder = profile.join("build").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(file), "").unwrap();
            folder
        };
        let shared = folder("shared", "libdemo.so.1");
        let fixed = folder("static", "libdemo.a");
        let outside = root.path().canonicalize().unwrap();
        std::fs::write(outside.join("libother.so"), "").unwrap();
        let mut libraries = Libraries::default();
        let native = format!("native={}", shared.display());
        let named = [native.as_str(), fixed.to_str().unwrap(), "relative"];
        libraries.add_linked(named.into_iter().chain(outside.to_str()));
        let rust = profile.join("build/rust/0a1b/out");
        libraries.add_crate(&[rust.join("librust.so")]);
        let profiles = BTreeSet::from([profile.clone()]);
        let want = BTreeSet::from([profile.join("deps"), profile, shared, rust]);
        assert_eq!(libraries.folders(&profiles), want);
    }
}
