//! Discover runnable targets from local manifests without invoking their tools.

mod discover;
mod members;

pub use discover::targets;
use fastgate_diag::{Diagnostic, Location, codes};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// An unreadable manifest or project path, with the command that documents discovery.
pub fn unreadable(path: &Path, why: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::error(
        &codes::config::UNREADABLE,
        format!("{}: {why}", path.display()),
    )
    .at(Location::file(path))
    .next("fastgate init --help")
}

/// A manifest-derived target and the settings used to seed its config.
pub struct Target {
    pub name: String,
    pub source: PathBuf,
    pub config: TargetConfig,
}

/// The settings for one discovered target.
#[derive(Serialize)]
#[serde(tag = "runner", rename_all = "snake_case")]
pub enum TargetConfig {
    Rust {
        manifest: PathBuf,
        packages: Vec<String>,
    },
    Command {
        #[serde(skip_serializing_if = "at_root")]
        cwd: PathBuf,
        command: Vec<String>,
    },
}

fn at_root(path: &Path) -> bool {
    path == Path::new(".")
}

impl Target {
    fn rust(name: String, manifest: PathBuf) -> Self {
        Self {
            source: manifest.clone(),
            config: TargetConfig::Rust {
                manifest,
                packages: vec![name.clone()],
            },
            name: target_name("rust", &name),
        }
    }

    fn command(
        prefix: &str,
        name: String,
        cwd: PathBuf,
        command: &[&str],
        source: PathBuf,
    ) -> Self {
        Self {
            name: target_name(prefix, &name),
            source,
            config: TargetConfig::Command {
                cwd,
                command: command.iter().map(|word| (*word).to_owned()).collect(),
            },
        }
    }
}

fn target_name(prefix: &str, name: &str) -> String {
    let normalized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = normalized.trim_matches('-');
    let label = if trimmed.is_empty() {
        "project"
    } else {
        trimmed
    };
    format!("{prefix}-{label}")
}

fn name_targets(targets: &mut [Target]) {
    let mut used = BTreeSet::new();
    for target in targets {
        if used.insert(target.name.clone()) {
            continue;
        }
        for n in 2.. {
            let name = format!("{}-{n}", target.name);
            if used.insert(name.clone()) {
                target.name = name;
                break;
            }
        }
    }
}
