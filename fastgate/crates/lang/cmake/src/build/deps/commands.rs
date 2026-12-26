//! Custom-command inputs and uncompiled outputs parsed from CMake's Ninja or Make rules.
//!
//! A build command that produces at least one compiled file (named in `made`) counts its checkout
//! inputs through what it produces: those inputs join the build-read set, and every OTHER output
//! of that command that exists as a file in the build folder counts by content for every program.
//! Commands with no compiled output (such as a copy + stamp command) are left untouched so their
//! inputs keep counting for all programs.

mod make;
mod ninja;

use super::shortened;
use fastgate_base::path::canonical;
use std::collections::BTreeSet;
use std::path::Path;

/// Checkout inputs and uncompiled build-folder outputs of source-generating build commands.
#[derive(Debug, Default)]
pub(crate) struct Generated {
    /// Project-relative slash paths of checkout inputs read by taken commands.
    pub built: BTreeSet<String>,
    /// Build-dir-relative slash paths of uncompiled outputs of taken commands that exist as files.
    pub outputs: Vec<String>,
}

pub(super) struct Command {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

/// Parses CMake's Ninja or Make rule files in `dir` once (without starting `ninja`) and returns
/// the checkout inputs and uncompiled existing outputs of commands with at least one output in
/// `made`.
pub(crate) fn generated(dir: &Path, made: &BTreeSet<String>, roots: &[&Path]) -> Generated {
    let made_norm: BTreeSet<String> = made
        .iter()
        .map(|path| shortened(path))
        .filter(|path| !path.is_empty())
        .collect();
    if made_norm.is_empty() {
        return Generated::default();
    }
    let real_dir = canonical(dir).unwrap_or_else(|_| dir.to_path_buf());
    let norm_roots: Vec<String> = roots
        .iter()
        .filter_map(|root| root.to_str().map(normalize_abs))
        .collect();
    let commands = if dir.join("build.ninja").is_file() {
        ninja::commands(dir)
    } else {
        make::commands(dir)
    };
    let mut built = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for command in commands {
        let mut rel_outputs = BTreeSet::new();
        for out in &command.outputs {
            if let Some(rel) = in_dir(out, dir, &real_dir) {
                rel_outputs.insert(rel);
            }
        }
        if !rel_outputs.iter().any(|rel| made_norm.contains(rel)) {
            continue;
        }
        for input in &command.inputs {
            if let Some(rel) = in_checkout(input, dir, &norm_roots) {
                built.insert(rel);
            }
        }
        for rel in rel_outputs {
            if !made_norm.contains(&rel) && dir.join(&rel).is_file() {
                outputs.insert(rel);
            }
        }
    }
    Generated {
        built,
        outputs: outputs.into_iter().collect(),
    }
}

/// Normalizes an absolute path (preserving leading `/`) by collapsing `.` and `..`.
fn normalize_abs(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    format!("/{}", parts.join("/"))
}

/// Normalizes `raw` to a slash path relative to `dir`, returning `None` if it lies outside `dir`.
fn in_dir(raw: &str, dir: &Path, real_dir: &Path) -> Option<String> {
    let rel = if Path::new(raw).is_absolute() {
        let abs = normalize_abs(raw);
        let stripped = [dir, real_dir].iter().find_map(|base| {
            let prefix = normalize_abs(base.to_str()?);
            let rest = abs.strip_prefix(&prefix)?;
            rest.strip_prefix('/')
        })?;
        stripped.to_owned()
    } else {
        shortened(raw)
    };
    if rel.is_empty() || rel == ".." || rel.starts_with("../") {
        None
    } else {
        Some(rel)
    }
}

/// Normalizes `raw` to a project-relative slash path if it lies under one of `roots`.
fn in_checkout(raw: &str, dir: &Path, roots: &[String]) -> Option<String> {
    let abs = if Path::new(raw).is_absolute() {
        normalize_abs(raw)
    } else {
        let joined = dir.join(raw);
        normalize_abs(joined.to_str()?)
    };
    for root in roots {
        if let Some(rest) = abs.strip_prefix(root)
            && let Some(rel) = rest.strip_prefix('/')
            && !rel.is_empty()
        {
            return Some(rel.to_owned());
        }
    }
    None
}
