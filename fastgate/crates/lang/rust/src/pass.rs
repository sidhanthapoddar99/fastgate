//! What a Rust target's tests can see, so a pass of the target is reused only while all of it
//! holds: the folders of the packages it tests and of every local package they depend on, the
//! workspace's manifest and lockfile, Cargo's configs with the programs they name and the toolchain
//! files from the target's folder up, and the reports of the compiler and Cargo that build it.
//! Whatever this cannot place is an error, so the target runs fresh.

mod local;

use crate::metadata::{Query, graph::Metadata};
use fastgate_base::executable::candidates;
use fastgate_run::language::{Ask, PassInputs, ToolQuery};
use fastgate_workspace::config::{Run, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The files rustup reads to pick a toolchain, in each folder from the target's folder up.
/// The files that name a folder's toolchain, first the one that wins.
pub(crate) const TOOLCHAIN_FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

/// The keys of a config's `build` table, also read from the environment, that name a program Cargo
/// runs around the compiler or for doctests.
const BUILD_PROGRAMS: [&str; 3] = ["rustc-wrapper", "rustc-workspace-wrapper", "rustdoc"];

/// What a pass of the Rust target `run` depends on. `ask` runs Cargo or the compiler in the
/// target's environment `env`.
pub fn inputs(
    root: &Path,
    run: &Run,
    env: &BTreeMap<String, String>,
    ask: &Ask<'_>,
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
    let query = ToolQuery {
        program: "cargo".into(),
        args,
        cwd: cwd.clone(),
    };
    let compiler = env
        .get("RUSTC")
        .or_else(|| env.get("CARGO_BUILD_RUSTC"))
        .map_or("rustc", String::as_str);
    // Each answer takes a tool's start, so the three are asked at the same moment.
    let (text, cargo, rustc) = std::thread::scope(|threads| {
        let cargo = threads.spawn(|| version(ask, "cargo", &cwd));
        let rustc = threads.spawn(|| version(ask, compiler, &cwd));
        (ask(&query), joined(cargo), joined(rustc))
    });
    let metadata: Metadata =
        serde_json::from_str(&text?).map_err(|_| "Cargo metadata could not be read")?;
    let mut found = Found::default();
    let workspace = canonical(&metadata.workspace_root)?;
    let members = local::members(&metadata)?;
    local::packages(
        &metadata,
        &members,
        &manifest,
        &test.build.packages,
        &mut found.folders,
    )?;
    for name in ["Cargo.toml", "Cargo.lock"] {
        found.file(&workspace.join(name), true)?;
    }
    let group = match &test.build.group {
        Some(group) => Some(group_inputs(
            &metadata, &members, &manifest, group, &mut found,
        )?),
        None => None,
    };
    settings(&cwd, env, &mut found)?;
    let mut facts = vec![("cargo".to_owned(), cargo?), ("rustc".to_owned(), rustc?)];
    facts.push((
        "build targets".to_owned(),
        local::build_targets(&members, &found.folders),
    ));
    facts.extend(group.map(|targets| ("group targets".to_owned(), targets)));
    if !found.programs.is_empty() {
        let programs: Vec<_> = found.programs.into_iter().collect();
        facts.push(("programs".to_owned(), programs.join("\n")));
    }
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

/// The files and folders found so far, the settings files looked for and absent, and where each
/// program that the settings name was found.
#[derive(Default)]
struct Found {
    folders: BTreeSet<PathBuf>,
    files: BTreeSet<PathBuf>,
    absent: BTreeSet<PathBuf>,
    programs: BTreeSet<String>,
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

    /// Records the file that each word of a program's setting leads to from `folder`, because an
    /// argument can be the script that the program runs, or that the word leads to none.
    fn program<'w>(
        &mut self,
        folder: &Path,
        search: &OsStr,
        words: impl IntoIterator<Item = &'w str>,
    ) -> Result<(), String> {
        for word in words.into_iter().filter(|word| !word.is_empty()) {
            let place = candidates(folder, search, word).find(|path| path.is_file());
            let place = place.map(|path| canonical(&path)).transpose()?;
            self.programs.insert(match &place {
                Some(path) => format!("{word} is {}", path.display()),
                None => format!("{word} is absent"),
            });
            if let Some(path) = place {
                self.file(&path, true)?;
            }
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
    members: &local::Members<'_>,
    manifest: &Path,
    group: &fastgate_workspace::config::RustGroup,
    found: &mut Found,
) -> Result<String, String> {
    let mut reached = BTreeSet::new();
    local::packages(metadata, members, manifest, &group.packages, &mut reached)?;
    for folder in reached {
        found.file(&folder.join("Cargo.toml"), true)?;
    }
    local::group_targets(metadata, members, manifest, &group.packages)
}

/// Cargo's configs and rustup's toolchain files, from the target's folder up and in the Cargo home
/// the target's environment `env` gives, with the programs that they or `env` put around the
/// compiler and the tests. A config that names its own compiler, overrides package paths or patches
/// dependencies is refused, because what it points at is not keyed.
fn settings(cwd: &Path, env: &BTreeMap<String, String>, found: &mut Found) -> Result<(), String> {
    let search = OsStr::new(crate::toolchain::configured(env, "PATH").unwrap_or_default());
    for (name, value) in env {
        let name = name.to_ascii_lowercase().replace('_', "-");
        let setting = name.strip_prefix("cargo-build-").unwrap_or(&name);
        if BUILD_PROGRAMS.contains(&setting) {
            found.program(cwd, search, [value.as_str()])?;
        } else if name.starts_with("cargo-target-") && name.ends_with("-runner") {
            found.program(cwd, search, value.split_whitespace())?;
        }
    }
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
        // Cargo reads a path in a config from the folder that holds the config's own folder.
        let base = config.parent().and_then(Path::parent).unwrap_or(cwd);
        found.program(base, search, programs(&doc))?;
    }
    for folder in cwd.ancestors() {
        for name in TOOLCHAIN_FILES {
            found.file(&folder.join(name), false)?;
        }
    }
    Ok(())
}

/// The words of each setting in one Cargo config that names a program to run around the compiler or
/// a test. Only a runner can have arguments.
fn programs(config: &toml::Value) -> Vec<&str> {
    let build = BUILD_PROGRAMS
        .iter()
        .filter_map(|name| config.get("build")?.get(*name)?.as_str());
    let targets = config.get("target").and_then(toml::Value::as_table);
    let runners = targets
        .into_iter()
        .flat_map(|targets| targets.values())
        .filter_map(|target| target.get("runner"));
    let words = runners.flat_map(|runner| match runner.as_array() {
        Some(words) => words.iter().filter_map(toml::Value::as_str).collect(),
        None => runner
            .as_str()
            .map_or_else(Vec::new, |text| text.split_whitespace().collect()),
    });
    build.chain(words).collect()
}

/// What a tool says about its own version, with its build's commit when it gives one.
fn version(ask: &Ask<'_>, program: &str, cwd: &Path) -> Result<String, String> {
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

/// A thread's answer. A panic in it goes on in the caller.
fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    fastgate_base::path::canonical(path)
        .map_err(|_| format!("{} could not be resolved", path.display()))
}

#[cfg(test)]
mod tests;
