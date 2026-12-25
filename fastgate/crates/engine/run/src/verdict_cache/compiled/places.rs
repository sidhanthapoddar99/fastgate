//! The folders and files that say whose a file is that a build read: a package's, the key's, or the
//! toolchain's.

use fastgate_cache::input::{InputKind, InputStamp};
use fastgate_reuse::compiled::CompiledInputs;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// The folder of each manifest that the build read, without `..`.
pub(super) fn packages(compiled: &CompiledInputs) -> HashSet<PathBuf> {
    let manifests = compiled
        .files
        .keys()
        .map(|path| fastgate_base::path::lexical(path));
    let manifests = manifests.filter(|path| path.ends_with("Cargo.toml"));
    manifests
        .filter_map(|path| Some(path.parent()?.to_owned()))
        .collect()
}

/// The regular files the declared inventory already holds, as absolute paths.
pub(super) fn inventory_files(root: &Path, stamps: &[InputStamp]) -> HashSet<PathBuf> {
    stamps
        .iter()
        .map(InputStamp::key)
        .filter(|(_, kind)| {
            matches!(
                kind,
                InputKind::Content
                    | InputKind::NativeContent
                    | InputKind::Named
                    | InputKind::Executable
            )
        })
        .map(|(path, _)| root.join(path))
        .collect()
}

pub(super) fn with_canonical(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    dirs.into_iter()
        .flat_map(|dir| [fastgate_base::path::canonical(&dir).ok(), Some(dir)])
        .flatten()
        .collect()
}

/// Where Cargo keeps downloaded crates, and the compiler's own library sources. The lockfile and
/// the toolchain's report key them. A folder that holds the checkout is none of these.
pub(super) fn registry_and_toolchain_dirs(
    root: &Path,
    stamps: &[InputStamp],
    launched: &BTreeMap<String, String>,
) -> Vec<PathBuf> {
    let folder = |name: &str, default: &str| {
        let set = |name: &str| {
            let launched = launched.get(name).map(PathBuf::from);
            launched.or_else(|| std::env::var_os(name).map(PathBuf::from))
        };
        set(name).or_else(|| Some(set("HOME")?.join(default)))
    };
    let mut raw = Vec::new();
    if let Some(cargo) = folder("CARGO_HOME", ".cargo") {
        raw.extend([cargo.join("registry"), cargo.join("git")]);
    }
    raw.extend(folder("RUSTUP_HOME", ".rustup").map(|rustup| rustup.join("toolchains")));
    for (path, kind) in stamps.iter().map(InputStamp::key) {
        let is_program = matches!(kind, InputKind::Executable | InputKind::NativeContent);
        let is_rustc = path.ends_with("bin/rustc") || path.ends_with("bin/rustc.exe");
        if is_program
            && is_rustc
            && let Some(prefix) = path.ancestors().nth(2)
        {
            raw.push(prefix.join("lib/rustlib"));
        }
    }
    let mut dirs = with_canonical(raw);
    dirs.retain(|dir| !root.starts_with(dir));
    dirs
}
