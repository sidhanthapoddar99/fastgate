//! What a Rust target's tests can see, so a pass of the target is reused only while all of it
//! holds: the folders of the packages it tests and of every local package they depend on, the
//! workspace's manifest and lockfile, Cargo's configs with the programs they name and the toolchain
//! files from the target's folder up, and the reports of the compiler and Cargo that build it.
//! Required build facts must be complete. A partial doctest scan adds the known inputs and warns.

mod doctests;
mod local;

use crate::builds::notes::Builds;
use crate::cargo_files::config_base;
use crate::metadata::{
    Query,
    graph::{Metadata, Package},
};
use fastgate_base::executable::{candidates, relative_entry};
use fastgate_base::ignored::CARGO_TAG;
use fastgate_base::toolchain_files;
use fastgate_run::language::{Ask, Fact, Ignored, Listed, PassInputs, TestsFrom, ToolQuery};
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RunKind, RustBuild};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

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
    inputs_with(root, run, env, ask, None, (&Builds::none(), None))
}

/// [`inputs`] with access to the run's build-folder notes and settled build placement, so a target
/// whose build folder decides between its group's build and its own knows which build it makes.
pub(crate) fn inputs_with(
    root: &Path,
    run: &Run,
    env: &BTreeMap<String, String>,
    ask: &Ask<'_>,
    listed: Option<&Listed<'_>>,
    (builds, placement): (&Builds<'_>, Option<&Placement>),
) -> Result<PassInputs, String> {
    let RunKind::Rust(test) = &run.kind else {
        return Err("the target is not a Rust target".into());
    };
    let cwd = run.cwd.clone().unwrap_or_else(|| root.to_owned());
    let manifest = canonical(&root.join(&test.build.manifest_declared))?;
    let metadata = Query {
        offline: true,
        resolve: false,
    };
    let query = ToolQuery::new("cargo", metadata.args(&manifest.to_string_lossy()), &cwd);
    let compiler = env
        .get("RUSTC")
        .or_else(|| env.get("CARGO_BUILD_RUSTC"))
        .map_or("rustc", String::as_str);
    let get = |name: &str| env.get(name).map(std::ffi::OsString::from);
    for program in ["cargo", compiler] {
        if crate::toolchain::would_install(&cwd, program, &get) {
            return Err(format!("rustup has no toolchain installed for `{program}`"));
        }
    }
    // Each answer takes a tool's start, so the three are asked at the same moment.
    let (text, cargo, rustc) = std::thread::scope(|threads| {
        let cargo = threads.spawn(|| version(ask, "cargo", &cwd));
        let rustc = threads.spawn(|| version(ask, compiler, &cwd));
        (ask(&query), joined(cargo), joined(rustc))
    });
    let text = text?;
    let unread = "Cargo metadata could not be read";
    let metadata: Metadata = serde_json::from_str(&text).map_err(|_| unread)?;
    let rustc = rustc?;
    let tests_from = decide_tests_from(
        (root, run, &test.build),
        (&text, &rustc),
        env,
        (builds, placement),
    )?;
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
    // Even for a single selected package, Cargo resolves the workspace
    // through each member manifest. An open there is a known build input.
    found
        .files
        .extend(metadata.packages.iter().map(|p| p.manifest_path.clone()));
    let group = match &test.build.group {
        Some(group) if group.is_shared() => Some(group_inputs(
            &metadata, &members, &manifest, group, &mut found,
        )?),
        _ => None,
    };
    let runtime = settings(&cwd, env, &mut found)?;
    if test.runs_doctests() {
        doctested(ask, listed, (root, &cwd, &manifest), &metadata, &mut found);
    }
    let mut facts = vec![Fact::plain("cargo", cargo?), Fact::plain("rustc", rustc)];
    if !runtime.is_empty() {
        // The config files already key the values. Record which defaults actually
        // apply without binding relative paths to this checkout's absolute root.
        let names = runtime.into_keys().collect::<Vec<_>>();
        facts.push(Fact::plain(
            "Cargo test environment",
            serde_json::to_string(&names).expect("variable names serialize"),
        ));
    }
    facts.push(Fact::plain(
        "build targets",
        local::build_targets(&members, &found.folders),
    ));
    facts.extend(group.map(|targets| Fact::plain("group targets", targets)));
    let programs = found.programs.iter();
    facts.extend(programs.map(|said| Fact::set_by_a_person("program", said, root)));
    // A parallel worker may see the build folder before Cargo creates
    // its cache markers. Use the output paths Cargo already reported.
    let target = test
        .build
        .target_dir
        .as_ref()
        .map(|path| cwd.join(path))
        .or_else(|| metadata.target_directory.clone());
    let build = metadata
        .build_directory
        .filter(|path| Some(path) != metadata.target_directory.as_ref());
    // Beside a build folder of its own, the target folder holds finished programs, which count.
    let marked = build.as_ref().or(target.as_ref()).cloned();
    Ok(PassInputs {
        build_mark: marked.map(|folder| (folder, CARGO_TAG)),
        build_outputs: target.into_iter().chain(build).collect(),
        warning: found.warning,
        whole_reach: found.whole_reach,
        tests_from,
        folders: found.folders.into_iter().collect(),
        files: found.files.into_iter().collect(),
        facts,
        ignored: Ignored::OwnPackages,
        ..PassInputs::default()
    })
}

/// Which build gives `run` its tests when its group allows either its own build or the group's.
/// For an `only_held` group, asks the build folder once whether it holds the group's build.
fn decide_tests_from(
    (root, run, build): (&Path, &Run, &RustBuild),
    (text, rustc): (&str, &str),
    env: &BTreeMap<String, String>,
    (builds, placement): (&Builds<'_>, Option<&Placement>),
) -> Result<Option<TestsFrom>, String> {
    let Some(group) = build.group.as_deref().filter(|group| group.either()) else {
        return Ok(None);
    };
    let unread = "Cargo metadata could not be read";
    let runner_meta = serde_json::from_str(text).map_err(|_| unread)?;
    let from = if group.guest {
        let own = (&build.packages[..], &build.targets);
        crate::runner::tests_from(group, own, &runner_meta)
    } else {
        None
    };
    if group.guest && from != Some(TestsFrom::HeldBuild) {
        return Ok(from);
    }
    if !group.only_held || !builds.has_home() {
        return Ok(from);
    }
    let held = crate::runner::group_is_held(
        builds,
        root,
        run,
        (build, group),
        (&runner_meta, rustc),
        env,
        placement,
    );
    Ok(Some(match held {
        Some(true) => TestsFrom::GroupBuild,
        Some(false) => TestsFrom::OwnBuild,
        None => TestsFrom::HeldBuild,
    }))
}

/// Adds the files that the doctests of the packages in `found.folders` can read. `metadata` lists no
/// package outside the workspace, so Cargo is asked for its full graph when a folder is one's.
/// Without that answer the listed packages still count, and a warning names the one that is not.
fn doctested(
    ask: &Ask<'_>,
    listed: Option<&Listed<'_>>,
    (root, cwd, manifest): (&Path, &Path, &Path),
    metadata: &Metadata,
    found: &mut Found,
) {
    let folders = &found.folders;
    let unlisted = |local: &[(&Package, PathBuf)]| {
        let listed = |folder: &PathBuf| local.iter().any(|(_, at)| at == folder);
        folders.iter().find(|folder| !listed(folder))
    };
    let mut local = local_packages(metadata, folders);
    // The cache cannot key a package folder outside the checkout. Asking
    // Cargo for its full graph there buys neither a pass nor a better key.
    // A sibling of a nested project can still belong to the same checkout.
    let full = (unlisted(&local).is_some() && keyable_folders(root, folders))
        .then(|| graph(ask, cwd, manifest))
        .flatten();
    if let Some(full) = &full {
        local = local_packages(full, folders);
    }
    // The scan reads no source outside the checkout, whose top is a few looks up at most.
    let checkout = fastgate_workspace::git::checkout_root(root)
        .or_else(|| fastgate_base::path::canonical(root).ok())
        .unwrap_or_else(|| root.to_owned());
    let scan = doctests::scan_listed(&local, &checkout, listed);
    found.warning = scan.warning.or_else(|| {
        Some(format!(
            "Rust doctest package at `{}:1` was not listed. A saved pass may miss an input.",
            unlisted(&local)?.join("Cargo.toml").display()
        ))
    });
    found.files.extend(scan.files);
    found.whole_reach = scan.unnamed;
}

/// Cargo's graph of the workspace at `manifest` with every dependency, path packages among them.
fn graph(ask: &Ask<'_>, cwd: &Path, manifest: &Path) -> Option<Metadata> {
    let query = Query {
        offline: true,
        resolve: true,
    };
    let query = ToolQuery::new("cargo", query.args(&manifest.to_string_lossy()), cwd);
    serde_json::from_str(&ask(&query).ok()?).ok()
}

fn keyable_folders(root: &Path, folders: &BTreeSet<PathBuf>) -> bool {
    let inside = |top: &Path| folders.iter().all(|folder| folder.starts_with(top));
    inside(root)
        || fastgate_workspace::git::checkout_root(root)
            .as_deref()
            .is_some_and(inside)
}

/// Each package of `metadata` whose folder is in `folders`, with that folder.
fn local_packages<'m>(
    metadata: &'m Metadata,
    folders: &BTreeSet<PathBuf>,
) -> Vec<(&'m Package, PathBuf)> {
    let folder = |package: &'m Package| {
        let manifest = canonical(&package.manifest_path).ok()?;
        let folder = manifest
            .parent()
            .filter(|folder| folders.contains(*folder))?;
        Some((package, folder.to_owned()))
    };
    metadata.packages.iter().filter_map(folder).collect()
}

/// The files and folders found so far, and where each program that the settings name was found. A
/// settings file that is absent leaves no trace: the folders above a checkout are others in each
/// worktree, and one that appears is an input from then on.
#[derive(Default)]
struct Found {
    warning: Option<String>,
    /// Whether a doc macro may read a listed file that no path names.
    whole_reach: bool,
    folders: BTreeSet<PathBuf>,
    files: BTreeSet<PathBuf>,
    programs: BTreeSet<String>,
}

impl Found {
    /// Records `path` as a file and says whether one is there. Anything else there, or a required
    /// file that is absent, is an error.
    fn file(&mut self, path: &Path, required: bool) -> Result<bool, String> {
        if fastgate_base::forbidden(path) {
            return Err(format!(
                "a Rust setting is a private path: {}",
                path.display()
            ));
        }
        match fastgate_base::fs::inspect::absolute(path) {
            Ok(Some(meta)) if meta.is_file() => {
                self.files.insert(path.to_owned());
                Ok(true)
            }
            Ok(None) if !required => Ok(false),
            Ok(None) => Err(format!("{} is missing", path.display())),
            _ => Err(format!("{} is not a regular file", path.display())),
        }
    }

    /// Records where the program a setting names, its first word, is found from `folder`: each
    /// candidate the system may start, with the Cargo home `home`. Each later word is an argument,
    /// recorded as the file it leads to, because an argument can be the script that the program
    /// reads. A word that leads nowhere is recorded as absent. Cargo starts a program from more
    /// than one folder, so one that a relative entry of `search` may find is an error.
    fn program<'w>(
        &mut self,
        folder: &Path,
        search: &OsStr,
        home: Option<&Path>,
        words: impl IntoIterator<Item = &'w str>,
    ) -> Result<(), String> {
        let mut words = words.into_iter().filter(|word| !word.is_empty());
        if let Some(word) = words.next() {
            if !word.contains(std::path::is_separator) && relative_entry(search) {
                return Err(format!(
                    "`{word}` is looked up through a relative entry of PATH, which leads elsewhere \
                     from each folder Cargo starts it in"
                ));
            }
            for place in crate::toolchain::program_paths(folder, search, word, home) {
                self.place(word, place)?;
            }
        }
        for word in words {
            let place = candidates(folder, search, word).find(|path| path.is_file());
            self.place(word, place)?;
        }
        Ok(())
    }

    fn place(&mut self, word: &str, place: Option<PathBuf>) -> Result<(), String> {
        let place = place.map(|path| canonical(&path)).transpose()?;
        self.programs.insert(match &place {
            Some(path) => format!("{word} is {}", path.display()),
            None => format!("{word} is absent"),
        });
        if let Some(path) = place {
            self.file(&path, true)?;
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
fn settings(
    cwd: &Path,
    env: &BTreeMap<String, String>,
    found: &mut Found,
) -> Result<BTreeMap<String, String>, String> {
    let search = OsStr::new(fastgate_base::env::lookup(env, "PATH").unwrap_or_default());
    let given = |name: &str| fastgate_base::env::lookup(env, name).map(OsString::from);
    let home = crate::toolchain::home(cwd, given);
    if home.is_none() {
        return Err("the target's environment places no Cargo home".into());
    }
    let home = home.as_deref();
    for (name, value) in env {
        let name = name.to_ascii_lowercase().replace('_', "-");
        let setting = name.strip_prefix("cargo-build-").unwrap_or(&name);
        if BUILD_PROGRAMS.contains(&setting) {
            found.program(cwd, search, home, [value.as_str()])?;
        } else if name.starts_with("cargo-target-") && name.ends_with("-runner") {
            found.program(cwd, search, home, value.split_whitespace())?;
        }
    }
    let runtime = crate::inputs::runtime::additions(cwd, given, |config, doc| {
        found.file(config, true)?;
        let compiler = doc.get("build").and_then(|build| build.get("rustc"));
        if compiler.is_some() || doc.get("paths").is_some() || doc.get("patch").is_some() {
            return Err(format!(
                "Cargo config {} names a compiler, package paths or patches",
                config.display()
            ));
        }
        let base = config_base(config).unwrap_or(cwd);
        for words in programs(doc) {
            found.program(base, search, home, words)?;
        }
        Ok(())
    })?;
    nearest_toolchain(cwd, found)?;
    Ok(runtime)
}

/// Records the toolchain files from `cwd` up to the first folder that has one, because rustup
/// looks no further up.
fn nearest_toolchain(cwd: &Path, found: &mut Found) -> Result<(), String> {
    for folder in cwd.ancestors() {
        let mut names = false;
        for name in toolchain_files::NAMES {
            names |= found.file(&folder.join(name), false)?;
        }
        if names {
            break;
        }
    }
    Ok(())
}

/// The words of each setting in one Cargo config that names a program to run around the compiler or
/// a test, one list per setting with the program first. Only a runner can have arguments.
fn programs(config: &toml::Value) -> Vec<Vec<&str>> {
    let build = BUILD_PROGRAMS
        .iter()
        .filter_map(|name| config.get("build")?.get(*name)?.as_str())
        .map(|program| vec![program]);
    let targets = config.get("target").and_then(toml::Value::as_table);
    let runners = targets
        .into_iter()
        .flat_map(|targets| targets.values())
        .filter_map(|target| target.get("runner"));
    let words = runners.map(|runner| match runner.as_array() {
        Some(words) => words.iter().filter_map(toml::Value::as_str).collect(),
        None => runner
            .as_str()
            .map_or_else(Vec::new, |text| text.split_whitespace().collect()),
    });
    build.chain(words).collect()
}

/// What a tool says about its own version, with its build's commit when it gives one.
fn version(ask: &Ask<'_>, program: &str, cwd: &Path) -> Result<String, String> {
    let report = ask(&ToolQuery::new(program, ["-vV"], cwd))?;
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
