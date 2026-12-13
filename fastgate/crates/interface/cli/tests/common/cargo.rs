//! Cargo workspaces that a fixture writes.

use super::write;
use std::path::Path;

/// Writes the crate in the folder `path`, which names it. `extra` ends its manifest, and `source`
/// is its library.
pub(crate) fn write_crate(root: &Path, path: &str, extra: &str, source: &str) {
    let name = path.rsplit('/').next().expect("a crate name");
    let manifest =
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}");
    write(root, &format!("{path}/Cargo.toml"), &manifest);
    write(root, &format!("{path}/src/lib.rs"), source);
}

/// Writes a workspace of `crates`, each its name, the end of its manifest and its library.
pub(crate) fn write_workspace(root: &Path, crates: &[(&str, &str, &str)]) {
    let members: Vec<&str> = crates.iter().map(|(name, ..)| *name).collect();
    let manifest = format!("[workspace]\nresolver = '3'\nmembers = {members:?}\n");
    write(root, "Cargo.toml", &manifest);
    for (name, extra, source) in crates {
        write_crate(root, name, extra, source);
    }
}

/// Has Cargo write the real lockfile of the workspace in `dir`.
#[track_caller]
pub(crate) fn generate_lockfile(dir: &Path) {
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(dir)
        .output()
        .expect("cargo generate-lockfile");
    assert!(lock.status.success(), "{}", super::stderr(&lock));
}
