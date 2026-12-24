//! Why a run builds in its checkout's own folder instead of a lane. Each reason is something that
//! could give one checkout another one's result, or that Cargo would let override the lane.

use super::super::cargo_config::Config;
use super::super::{free_choice, rust_build};
use super::key::Key;
use crate::metadata::{Query, lint::Metadata};
use fastgate_workspace::config::{Run, RustBuild};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

const PATH: &str = "PATH";
/// The first Cargo whose names keep every kind of own crate apart.
const OLDEST_MINOR: u32 = 100;

/// The one Cargo workspace that `runs` build in when their settings allow a lane, read from files
/// and variables alone, and the key of its lane. `all` are the project's Cargo runs: one checkout
/// has one folder for all of them, so the key does not change with the choice. An error says why
/// the settings do not allow it.
pub(super) fn workspace_of(
    checkout: &Path,
    runs: &[&Run],
    all: &[&Run],
) -> Result<(PathBuf, Key), String> {
    if !cfg!(target_os = "linux") {
        return Err("build lanes work on Linux only".into());
    }
    let (mut found, mut key) = (None, Key::default());
    for run in runs {
        let (config, workspace) = free_choice(checkout, run)?;
        if found.as_ref().is_some_and(|other| *other != workspace) {
            return Err("the run builds two Cargo workspaces".into());
        }
        let search = undisturbed(&config, checkout, run)?.remove(PATH);
        key.add_path(search.unwrap_or_default().as_ref(), checkout)?;
        let target = workspace.join("target");
        if target.symlink_metadata().is_ok_and(|meta| !meta.is_dir()) {
            return Err("the checkout's target folder is a link".into());
        }
        found = Some(workspace);
    }
    for run in all {
        let config = Config::read(run.cwd.as_deref().unwrap_or(checkout), &run.env);
        let env = config.and_then(|config| Ok((undisturbed(&config, checkout, run)?, config)));
        // A run that gets no lane itself leaves nothing in one.
        if let Ok((env, config)) = env {
            let names = run.env.keys().chain(config.variables.keys());
            for name in names.filter(|name| *name != PATH) {
                key.add_variable(name, &env[name]);
            }
        }
    }
    let found = found.ok_or("the run has no Cargo build")?;
    Ok((found, key))
}

/// The variables of the run's builds. Refuses settings that would override the lane, or that differ
/// between checkouts where Cargo cannot tell.
fn undisturbed(
    config: &Config,
    checkout: &Path,
    run: &Run,
) -> Result<BTreeMap<String, String>, String> {
    if let Some(why) = config.unshared.values().next() {
        return Err(why.clone());
    }
    let mut sources = config.sources.iter();
    if let Some(folder) = sources.find(|dir| leads_into(&dir.to_string_lossy(), checkout)) {
        return Err(format!("outside crates come from {}", folder.display()));
    }
    let text = |value: OsString| value.to_string_lossy().into_owned();
    let process = std::env::vars_os().map(|(name, value)| (text(name), text(value)));
    let mut env: BTreeMap<String, String> = process.chain(run.env.clone()).collect();
    for (name, variable) in &config.variables {
        if variable.force || !env.contains_key(name) {
            env.insert(name.clone(), variable.value.clone());
        }
    }
    let compiler = |name: &&String| {
        let name = name.strip_prefix("CARGO_BUILD_").unwrap_or(name);
        ["RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"].contains(&name)
    };
    if let Some(name) = env.keys().find(compiler) {
        return Err(format!("`{name}` is set"));
    }
    let in_a_file = || names_a_toolchain_by_path(run.cwd.as_deref().unwrap_or(checkout));
    let toolchain = env.get("RUSTUP_TOOLCHAIN");
    if toolchain.map_or_else(in_a_file, |name| name.contains('/')) {
        return Err("the Rust toolchain is named by its path".into());
    }
    // The lane's key says which programs `PATH` leads to, and `_` is the shell's note of the last
    // command.
    let mut others = env.iter().filter(|(name, _)| *name != PATH && *name != "_");
    match others.find(|(_, value)| leads_into(value, checkout)) {
        Some((name, _)) => Err(format!("`{name}` holds the checkout's path")),
        None => Ok(env),
    }
}

/// Whether the toolchain file that counts in `cwd` names a folder. Cargo knows a compiler only by
/// what it says of its version, and two folders can hold two that say the same.
fn names_a_toolchain_by_path(cwd: &Path) -> bool {
    let mut files = cwd
        .ancestors()
        .flat_map(|dir| crate::pass::TOOLCHAIN_FILES.map(|name| dir.join(name)));
    let text = files.find_map(|file| std::fs::read_to_string(file).ok());
    // The file's older form is the name alone.
    text.is_some_and(|text| match toml::from_str::<toml::Value>(&text) {
        Ok(file) => file
            .get("toolchain")
            .and_then(|it| it.get("path"))
            .is_some(),
        Err(_) => text.contains('/'),
    })
}

/// Whether `value` holds the path of `checkout` or of something in it, in any spelling.
fn leads_into(value: &str, checkout: &Path) -> bool {
    let ends = |c: char| c.is_whitespace() || c.is_control() || ":;,='\"".contains(c);
    let mut paths = value
        .split(ends)
        .filter_map(|part| part.get(part.find('/')?..));
    let real = |path: &str| {
        let mut there = Path::new(path).ancestors();
        there.find_map(|path| fastgate_base::path::canonical(path).ok())
    };
    paths.any(|path| real(path).is_some_and(|path| path.starts_with(checkout)))
        || names(value, &checkout.to_string_lossy())
}

/// Whether `value` holds `path` itself or something below it, not a longer name beside it.
fn names(value: &str, path: &str) -> bool {
    value.match_indices(path).any(|(at, _)| {
        let next = value[at + path.len()..].chars().next();
        next.is_none_or(|c| !(c.is_alphanumeric() || "-_.".contains(c)))
    })
}

/// The names of a workspace's crates in the lane's build folder.
#[derive(Debug)]
pub(super) struct Crates {
    /// Those that only this workspace gives.
    pub own: BTreeSet<String>,
    /// Those that come from a registry or a Git repository.
    pub outside: BTreeSet<String>,
}

/// The names of the workspace's crates, when every crate that `runs` build is one of them or
/// comes from a registry or a Git repository, and Cargo is new enough. Asks Cargo.
pub(super) fn shareable(root: &Path, runs: &[&Run], workspace: &Path) -> Result<Crates, String> {
    let mut asked = BTreeSet::new();
    for run in runs {
        let cwd = run.cwd.as_deref().unwrap_or(root);
        if asked.insert((cwd, &run.env)) {
            new_enough(&cargo(cwd, &run.env, &["--version"])?)?;
        }
    }
    let run = runs.first().ok_or("the run has no Cargo build")?;
    let (offline, resolve) = (true, false);
    let manifest = workspace.join("Cargo.toml");
    let manifest = manifest
        .to_str()
        .ok_or("the workspace's path is not UTF-8")?;
    let words: Vec<&str> = Query { offline, resolve }
        .words()
        .into_iter()
        .chain([manifest])
        .collect();
    let text = cargo(run.cwd.as_deref().unwrap_or(root), &run.env, &words)?;
    let metadata: Metadata =
        serde_json::from_str(&text).map_err(|why| format!("Cargo's metadata: {why}"))?;
    let members: BTreeSet<String> = metadata.packages.into_iter().map(|p| p.name).collect();
    let lock = std::fs::read_to_string(workspace.join("Cargo.lock"))
        .map_err(|why| format!("Cargo.lock could not be read: {why}"))?;
    let builds = runs.iter().filter_map(|run| rust_build(run));
    own_crates(&lock, members, &selected(builds))
}

fn cargo(cwd: &Path, env: &BTreeMap<String, String>, words: &[&str]) -> Result<String, String> {
    let mut command = Command::new("cargo");
    command
        .args(words)
        .current_dir(cwd)
        .envs(env)
        .envs(fastgate_base::env::ASK_ONLY);
    let ask = || fastgate_base::launch::output(&mut command);
    let out = fastgate_base::started::asking(ask).ok();
    let out = out.filter(|out| out.status.success());
    out.and_then(|out| String::from_utf8(out.stdout).ok())
        .ok_or_else(|| format!("`cargo {}` failed", words[0]))
}

fn new_enough(version: &str) -> Result<(), String> {
    let number = version.split_whitespace().nth(1).unwrap_or_default();
    let mut parts = number.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(1)), Some(Ok(minor))) if minor >= OLDEST_MINOR => Ok(()),
        _ => Err(format!(
            "build lanes need Cargo 1.{OLDEST_MINOR}, and this is {number:?}"
        )),
    }
}

/// The packages the builds select, or none when one of them leaves the choice to Cargo.
fn selected<'a>(builds: impl Iterator<Item = &'a RustBuild>) -> Vec<&'a str> {
    let mut all = Vec::new();
    for build in builds {
        let group = build.group.as_ref().map(|group| &group.packages);
        if build.packages.is_empty() || group.is_some_and(Vec::is_empty) {
            return Vec::new();
        }
        let packages = build.packages.iter().chain(group.into_iter().flatten());
        all.extend(packages.map(String::as_str));
    }
    all
}

#[derive(Deserialize)]
struct Lockfile {
    #[serde(default)]
    package: Vec<Locked>,
}

#[derive(Deserialize)]
struct Locked {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

/// The members' names that no outside crate shares, unless a package of `selected`, or any member
/// when it is empty or names something else, reaches a path crate that is no member. Cargo gives
/// such a crate one name for every checkout. Every build is `--locked`, so the lockfile holds
/// every crate it can use.
fn own_crates(
    lock: &str,
    mut members: BTreeSet<String>,
    selected: &[&str],
) -> Result<Crates, String> {
    let lock: Lockfile = toml::from_str(lock).map_err(|why| format!("Cargo.lock: {why}"))?;
    let all = selected.is_empty() || selected.iter().any(|name| !members.contains(*name));
    let first = |package: &&Locked| {
        let name = package.name.as_str();
        package.source.is_none() && members.contains(name) && (all || selected.contains(&name))
    };
    let mut open: Vec<&Locked> = lock.package.iter().filter(first).collect();
    let mut seen = BTreeSet::new();
    while let Some(package) = open.pop() {
        if !seen.insert((&package.name, &package.version, &package.source)) {
            continue;
        }
        // Two path crates of one name, and one of them may be no member.
        let twin = |other: &&Locked| other.source.is_none() && other.name == package.name;
        let twins = lock.package.iter().filter(twin).count() > 1;
        if package.source.is_none() && (twins || !members.contains(&package.name)) {
            return Err(format!(
                "the path crate `{}` is no workspace member, and Cargo cannot tell the checkouts' \
                 copies apart",
                package.name
            ));
        }
        for dependency in &package.dependencies {
            // `name`, `name version` or `name version (source)`: as much as tells it apart.
            let mut words = dependency.split(' ');
            let (name, version) = (words.next(), words.next());
            open.extend(lock.package.iter().filter(|package| {
                Some(package.name.as_str()) == name
                    && version.is_none_or(|version| version == package.version)
            }));
        }
    }
    let outside = lock.package.into_iter().filter(|it| it.source.is_some());
    let outside: BTreeSet<String> = outside.map(|it| it.name).collect();
    members.retain(|name| !outside.contains(name));
    Ok(Crates {
        own: members,
        outside,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cargo_1_100_and_later_shares() {
        assert!(new_enough("cargo 1.101.0-nightly (abc 2026-11-20)").is_ok());
        assert!(new_enough("cargo 0.100.0").is_err() && new_enough("mystery").is_err());
    }

    #[test]
    fn a_path_crate_matters_only_to_the_packages_that_reach_it() {
        let lock = "version = 4\n\
            [[package]]\nname = 'app'\nversion = '0.1.0'\ndependencies = ['outside', 'yawn 1.0.0']\n\
            [[package]]\nname = 'doc'\nversion = '0.1.0'\ndependencies = ['app']\n\
            [[package]]\nname = 'lib'\nversion = '0.1.0'\ndependencies = ['outside']\n\
            [[package]]\nname = 'outside'\nversion = '1.0.0'\nsource = 'registry+x'\n\
            [[package]]\nname = 'yawn'\nversion = '1.0.0'\n";
        let members = || ["app", "doc", "lib"].map(str::to_owned).into();
        assert!(own_crates(lock, members(), &["lib"]).is_ok());
        let twin = "[[package]]\nname = 'lib'\nversion = '0.2.0'\n";
        assert!(own_crates(&format!("{lock}{twin}"), members(), &["lib"]).is_err());
        for reaches in [&["app"][..], &["doc"], &["lib", "doc"], &[], &["lib@0.1.0"]] {
            let why = own_crates(lock, members(), reaches).expect_err("a path crate");
            assert!(why.contains("`yawn`"), "{reaches:?}: {why}");
        }
    }

    #[test]
    fn a_narrowed_target_that_may_take_its_whole_build_leaves_the_packages_to_cargo() {
        let mut build = RustBuild {
            manifest: "Cargo.toml".to_owned(),
            manifest_declared: "Cargo.toml".into(),
            packages: Vec::new(),
            features: Vec::new(),
            target_dir: None,
            profile: None,
            targets: Default::default(),
            group: None,
            settings: Default::default(),
        };
        let whole = crate::builds::group::whole("all", &build);
        build.packages = vec!["lib".to_owned()];
        assert_eq!(selected([&build].into_iter()), ["lib"]);
        build.group = Some(Box::new(whole));
        assert!(selected([&build].into_iter()).is_empty());
    }

    #[test]
    fn a_longer_folder_name_is_not_the_checkout() {
        assert!(names("/w/slot-1/bin:/usr/bin", "/w/slot-1"));
        assert!(names("-L/w/slot-1", "/w/slot-1"));
        assert!(!names("/w/slot-10/bin", "/w/slot-1"));
    }
}
