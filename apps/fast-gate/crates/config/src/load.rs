//! Finds and loads a project's config: the file itself, found by walking up or named outright.

use crate::de::Sink;
use crate::parse::toml_doc;
use crate::read::read_project;
use crate::resolve::{Config, resolve};
use crate::tree::Node;
use fast_gate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

/// The project file's name.
pub const PROJECT_FILE: &str = "fast-gate.toml";

/// A loaded project.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The folder that holds the project file, the root of every path in it.
    pub root: PathBuf,
    /// The project file, absolute.
    pub file: PathBuf,
    pub config: Config,
}

/// Where the project file is: walked up to from a folder, or named outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Find {
    /// The first `fast-gate.toml` in this folder or one above it.
    Upward(PathBuf),
    /// This file. Its folder is the project root.
    File(PathBuf),
}

/// The project file and its root.
pub fn find(how: &Find) -> Result<(PathBuf, PathBuf), Diagnostic> {
    match how {
        Find::File(file) => {
            let file = std::path::absolute(file).map_err(|e| unreadable(file, &e))?;
            if !file.is_file() {
                return Err(Diagnostic::error(
                    &codes::config::NOT_FOUND,
                    format!("{} is not a file", file.display()),
                ));
            }
            let root = file.parent().map(Path::to_path_buf).unwrap_or_default();
            Ok((root, file))
        }
        Find::Upward(start) => {
            let start = std::path::absolute(start).map_err(|e| unreadable(start, &e))?;
            start
                .ancestors()
                .map(|dir| dir.join(PROJECT_FILE))
                .find(|f| f.is_file())
                .map(|f| (f.parent().map(Path::to_path_buf).unwrap_or_default(), f))
                .ok_or_else(|| {
                    Diagnostic::error(
                        &codes::config::NOT_FOUND,
                        format!(
                            "no {PROJECT_FILE} in {} or any folder above it",
                            start.display()
                        ),
                    )
                })
        }
    }
}

/// Loads the project config.
pub fn load(how: &Find) -> Result<Loaded, Vec<Diagnostic>> {
    let (root, file) = find(how).map_err(|d| vec![d])?;
    let tree = read_toml(&root, &file).map_err(|d| vec![d])?;
    let sink = Sink::default();
    let project = read_project(&tree, &sink);
    if !sink.is_empty() {
        return Err(sink.into_diagnostics());
    }
    let config = resolve(&project)?;
    Ok(Loaded { root, file, config })
}

/// Reads and parses one TOML file. Sources name it relative to the root when it sits under it.
pub(crate) fn read_toml(root: &Path, file: &Path) -> Result<Node, Diagnostic> {
    let text = std::fs::read_to_string(file).map_err(|e| unreadable(file, &e))?;
    toml_doc::parse(&text, &shown(root, file))
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(crate) fn shown(root: &Path, file: &Path) -> PathBuf {
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}

fn unreadable(file: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::error(
        &codes::config::UNREADABLE,
        format!("{} could not be read: {e}", file.display()),
    )
}
