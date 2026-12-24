//! Read Makefile dependency paths that prove which Rust modules Clippy checked.

use fastgate_lint::inputs::verified;
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 8 * 1024 * 1024;

pub(super) fn paths(file: &Path, workspace: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let mut text = String::new();
    verified::open(file)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(invalid());
    }
    fastgate_base::dep_info::parse(&text, workspace).ok_or_else(invalid)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid rustc dependency file")
}
