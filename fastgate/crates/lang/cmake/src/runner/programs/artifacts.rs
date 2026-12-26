//! Discovers ELF shared libraries (including `MODULE` plug-ins) and non-test helper executables
//! produced inside a CMake build folder.

use crate::sharing::link::elf::{self, ElfKind};
use fastgate_base::path::canonical;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// How many leading bytes to read when classifying an ELF binary before falling back to a full read.
const HEAD: u64 = 16 << 10;
const SKIP_DIRS: [&str; 3] = ["CMakeFiles", "Testing", ".git"];

/// Build-folder ELF artifacts outside `CMakeFiles`/`Testing`/`.git`.
#[derive(Debug, Default)]
pub(super) struct BuildArtifacts {
    /// Build-dir-relative slash paths of ELF shared/module libraries.
    pub shared_libs: Vec<String>,
    /// `(name, build_rel)` pairs for build-made ELF executables that are not any test's command.
    pub helper_exes: Vec<(String, String)>,
}

/// Scans `dir` once (skipping `CMakeFiles`, `Testing`, `.git`) for build-made ELF shared libraries
/// and non-test executables.
pub(super) fn scan(dir: &Path, test_programs: &BTreeSet<&Path>) -> BuildArtifacts {
    let real_dir = canonical(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut test_set = BTreeSet::new();
    for prog in test_programs {
        test_set.insert(canonical(prog).unwrap_or_else(|_| (*prog).to_path_buf()));
    }
    let mut shared_libs = BTreeSet::new();
    let mut helper_exes = BTreeSet::new();
    walk_dir(
        dir,
        dir,
        &real_dir,
        &test_set,
        &mut shared_libs,
        &mut helper_exes,
    );
    BuildArtifacts {
        shared_libs: shared_libs.into_iter().collect(),
        helper_exes: helper_exes.into_iter().collect(),
    }
}

/// Returns shared libraries in `shared_libs` whose canonical path is not in `loaded`.
pub(super) fn unloaded_libs(
    shared_libs: &[String],
    dir: &Path,
    loaded: &BTreeSet<PathBuf>,
) -> Vec<String> {
    shared_libs
        .iter()
        .filter(|rel| {
            let full = dir.join(rel);
            let real = canonical(&full).unwrap_or(full);
            !loaded.contains(&real)
        })
        .cloned()
        .collect()
}

fn walk_dir(
    root: &Path,
    cur: &Path,
    real_root: &Path,
    test_set: &BTreeSet<PathBuf>,
    shared_libs: &mut BTreeSet<String>,
    helper_exes: &mut BTreeSet<(String, String)>,
) {
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            let skip = entry
                .file_name()
                .to_str()
                .is_some_and(|name| SKIP_DIRS.contains(&name));
            if !skip {
                walk_dir(root, &path, real_root, test_set, shared_libs, helper_exes);
            }
            continue;
        }
        if ft.is_file() {
            inspect_file(root, &path, test_set, shared_libs, helper_exes);
        } else if ft.is_symlink() {
            inspect_symlink(&path, real_root, test_set, helper_exes);
        }
    }
}

fn inspect_file(
    root: &Path,
    path: &Path,
    test_set: &BTreeSet<PathBuf>,
    shared_libs: &mut BTreeSet<String>,
    helper_exes: &mut BTreeSet<(String, String)>,
) {
    let Some(rel) = path.strip_prefix(root).ok().and_then(slashed) else {
        return;
    };
    match classify(path) {
        Some(ElfKind::SharedLib) => {
            shared_libs.insert(rel);
        }
        Some(ElfKind::Executable) => {
            let real = canonical(path).unwrap_or_else(|_| path.to_path_buf());
            if !test_set.contains(&real)
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                helper_exes.insert((name.to_owned(), rel));
            }
        }
        None => {}
    }
}

fn inspect_symlink(
    path: &Path,
    real_root: &Path,
    test_set: &BTreeSet<PathBuf>,
    helper_exes: &mut BTreeSet<(String, String)>,
) {
    let Ok(real) = fs::canonicalize(path) else {
        return;
    };
    if test_set.contains(&real) {
        return;
    }
    let Some(target_rel) = real.strip_prefix(real_root).ok().and_then(slashed) else {
        return;
    };
    if classify(&real) == Some(ElfKind::Executable)
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
    {
        helper_exes.insert((name.to_owned(), target_rel));
    }
}

fn classify(path: &Path) -> Option<ElfKind> {
    let mut head = Vec::new();
    let file = File::open(path).ok()?;
    file.take(HEAD).read_to_end(&mut head).ok()?;
    if !head.starts_with(b"\x7fELF") {
        return None;
    }
    match elf::kind(&head) {
        Ok(kind) => kind,
        Err(_) => elf::kind(&fs::read(path).ok()?).ok().flatten(),
    }
}

fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    parts.map(|parts| parts.join("/"))
}
