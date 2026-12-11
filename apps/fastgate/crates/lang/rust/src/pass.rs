//! What a Rust target's tests can see, so a pass of the target is reused only while all of it
//! holds: the folders of the packages it tests and of every local package they depend on, the
//! workspace's manifest and lockfile, Cargo's configs and the toolchain files from the target's
//! folder up, and the reports of the compiler and Cargo that build it. Whatever this cannot place
//! is an error, so the target runs fresh.

mod local;

use crate::metadata::{Query, graph::Metadata};
use fastgate_run::language::{PassInputs, ToolQuery};
use fastgate_workspace::config::{Run, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The files rustup reads to pick a toolchain, in each folder from the target's folder up.
const TOOLCHAIN_FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

/// What a pass of the Rust target `run` depends on. `ask` runs Cargo or the compiler in the
/// target's environment `env`.
pub fn inputs(
    root: &Path,
    run: &Run,
    env: &BTreeMap<String, String>,
    ask: &mut dyn FnMut(&ToolQuery) -> Result<String, String>,
) -> Result<PassInputs, String> {
    let RunKind::Rust(test) = &run.kind else {
        return Err("the target is not a Rust target".into());
    };
    let cwd = run.cwd.clone().unwrap_or_else(|| root.to_owned());
    let manifest = canonical(&root.join(&test.build.manifest_declared))?;
    let mut args: Vec<String> = Query {
        offline: true,
        resolve: false,
    }
    .words()
    .into_iter()
    .map(str::to_owned)
    .collect();
    args.push(manifest.to_string_lossy().into_owned());
    let text = ask(&ToolQuery {
        program: "cargo".into(),
        args,
        cwd: cwd.clone(),
    })?;
    let metadata: Metadata =
        serde_json::from_str(&text).map_err(|_| "Cargo metadata could not be read")?;
    let mut found = Found::default();
    let workspace = canonical(&metadata.workspace_root)?;
    local::packages(
        &metadata,
        &manifest,
        &test.build.packages,
        &mut found.folders,
    )?;
    for name in ["Cargo.toml", "Cargo.lock"] {
        found.file(&workspace.join(name), true)?;
    }
    let group = match &test.build.group {
        Some(group) => Some(group_inputs(&metadata, &manifest, group, &mut found)?),
        None => None,
    };
    settings(&cwd, env, &mut found)?;
    let compiler = env
        .get("RUSTC")
        .or_else(|| env.get("CARGO_BUILD_RUSTC"))
        .map_or("rustc", String::as_str);
    let mut facts = vec![
        ("cargo".to_owned(), version(ask, "cargo", &cwd)?),
        ("rustc".to_owned(), version(ask, compiler, &cwd)?),
    ];
    facts.extend(group.map(|targets| ("group targets".to_owned(), targets)));
    if !found.absent.is_empty() {
        let absent: Vec<_> = found.absent.iter().map(|p| p.to_string_lossy()).collect();
        facts.push(("absent settings".to_owned(), absent.join("\n")));
    }
    Ok(PassInputs {
        folders: found.folders.into_iter().collect(),
        files: found.files.into_iter().collect(),
        facts,
    })
}

/// The files and folders found so far, and the settings files looked for and absent.
#[derive(Default)]
struct Found {
    folders: BTreeSet<PathBuf>,
    files: BTreeSet<PathBuf>,
    absent: BTreeSet<PathBuf>,
}

impl Found {
    /// Records `path` as a file or as absent; anything else there, or a required file that is
    /// absent, is an error.
    fn file(&mut self, path: &Path, required: bool) -> Result<(), String> {
        if fastgate_base::forbidden(path) {
            return Err(format!(
                "a Rust setting is a private path: {}",
                path.display()
            ));
        }
        match fastgate_base::fs::inspect::absolute(path) {
            Ok(Some(meta)) if meta.is_file() => {
                self.files.insert(path.to_owned());
            }
            Ok(None) if !required => {
                self.absent.insert(path.to_owned());
            }
            Ok(None) => return Err(format!("{} is missing", path.display())),
            _ => return Err(format!("{} is not a regular file", path.display())),
        }
        Ok(())
    }
}

/// What a target built in its group's one call reads beyond its own packages: the manifest of
/// every local package the call reaches, because each sets features Cargo turns on for the whole
/// call; and, as the returned fact, the build targets of the group's packages, which decide the
/// harnesses the call's kind flags select and so which members share the call. The target's
/// group itself, with every member's packages, features and kinds, is in its key's settings.
fn group_inputs(
    metadata: &Metadata,
    manifest: &Path,
    group: &fastgate_workspace::config::RustGroup,
    found: &mut Found,
) -> Result<String, String> {
    let mut reached = BTreeSet::new();
    local::packages(metadata, manifest, &group.packages, &mut reached)?;
    for folder in reached {
        found.file(&folder.join("Cargo.toml"), true)?;
    }
    local::targets(metadata, manifest, &group.packages)
}

/// Cargo's configs and rustup's toolchain files, from the target's folder up and in the Cargo home
/// the target's environment `env` gives. A config that names its own compiler, overrides package paths or patches dependencies is
/// refused, because what it points at is not keyed.
fn settings(cwd: &Path, env: &BTreeMap<String, String>, found: &mut Found) -> Result<(), String> {
    for config in crate::inputs::cargo_configs(cwd, env)? {
        found.file(&config, false)?;
        if !found.files.contains(&config) {
            continue;
        }
        let doc = crate::inputs::document(&config)?.unwrap_or(toml::Value::Integer(0));
        let compiler = doc.get("build").and_then(|build| build.get("rustc"));
        if compiler.is_some() || doc.get("paths").is_some() || doc.get("patch").is_some() {
            return Err(format!(
                "Cargo config {} names a compiler, package paths or patches",
                config.display()
            ));
        }
    }
    for folder in cwd.ancestors() {
        for name in TOOLCHAIN_FILES {
            found.file(&folder.join(name), false)?;
        }
    }
    Ok(())
}

/// What a tool says about its own version, with its build's commit when it gives one.
fn version(
    ask: &mut dyn FnMut(&ToolQuery) -> Result<String, String>,
    program: &str,
    cwd: &Path,
) -> Result<String, String> {
    let report = ask(&ToolQuery {
        program: program.to_owned(),
        args: vec!["-vV".to_owned()],
        cwd: cwd.to_owned(),
    })?;
    if report.trim().is_empty() {
        return Err(format!("{program} gave no version report"));
    }
    Ok(report)
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    fastgate_base::path::canonical(path)
        .map_err(|_| format!("{} could not be resolved", path.display()))
}

#[cfg(test)]
mod tests;
