//! The files that name the Rust toolchain of a folder and of everything below it, for each crate
//! that watches them, reads them or keys a pass by them.

use std::path::{Path, PathBuf};

/// Their names. When a folder holds both, rustup reads the first.
pub const NAMES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

/// Every place where rustup looks for one when a program starts in `cwd`, the one that wins first.
pub fn places(cwd: &Path) -> impl Iterator<Item = PathBuf> {
    cwd.ancestors()
        .flat_map(|folder| NAMES.map(|name| folder.join(name)))
}
