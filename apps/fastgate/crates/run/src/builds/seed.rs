//! Discover sibling Cargo targets for a native host debug build.

mod matching;

use super::{Placement, cargo_config, namespace_path, rust_build, workspace};
use crate::process::Launcher;
use fastgate_config::Run;
use fastgate_git::Repo;
use fastgate_queue::builds::seed::{self, Match, Placed};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

pub const ENABLE: &str = "FASTGATE_SEED_BUILDS";

pub(super) fn compiler_override(key: &str) -> bool {
    matches!(
        key,
        "RUSTC"
            | "RUSTC_WRAPPER"
            | "RUSTC_WORKSPACE_WRAPPER"
            | "CARGO_BUILD_RUSTC"
            | "CARGO_BUILD_RUSTC_WRAPPER"
            | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
            | "__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT"
            | "RUSTC_BOOTSTRAP"
    )
}

/// A run that needs fresh compiler evidence cannot let an external compiler or wrapper supply
/// an artifact while Cargo merely reports that its own unit was rebuilt.
pub(crate) fn direct_compiler_supported(cwd: &Path) -> Result<bool, String> {
    let environment = Default::default();
    let config = cargo_config::Config::read(cwd, &environment)?;
    Ok(config.direct_compiler_supported() && !matching::compiler_overridden(&environment))
}

pub(crate) fn prepare(
    root: &Path,
    run: &Run,
    placement: &Placement,
    cache: Option<&Path>,
    launcher: &Launcher,
) -> Option<String> {
    let environment = launcher.seed_environment()?;
    let build = rust_build(run)?;
    if !run.wrap.is_empty()
        || cargo_config::env(environment, ENABLE).is_some_and(|v| v == "0")
        || build
            .profile
            .as_deref()
            .is_some_and(|profile| !matches!(profile, "dev" | "test"))
    {
        return None;
    }
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let config = cargo_config::Config::read(cwd, environment).ok()?;
    if !config.seed_supported() || matching::compiler_overridden(environment) {
        return None;
    }
    let home = config.home.clone()?.canonicalize().ok()?;
    let workspace = workspace(cwd, &build.manifest).ok()?;
    let repo = Repo::open(root).ok()?;
    let disk = config
        .paths(cwd, &workspace, build.target_dir.as_deref())
        .ok()?
        .into_iter()
        .next()?;
    let inputs = Inputs::new(&repo, &workspace, &disk, placement)?;
    let (donors, lock) = inputs.donors(&repo)?;
    let packages = matching::packages(&lock)?;
    let compiler = matching::compiler(cwd, environment)?;
    let selected = Match {
        packages: &packages,
        cargo_home: &home,
        compiler: compiler.fingerprint,
        link_archives: compiler.replace_archives,
        deadline: Instant::now() + Duration::from_secs(3),
    };
    donors
        .iter()
        .find_map(|donor| inputs.seed(donor, cache, &selected))
}

struct Inputs<'a> {
    workspace: &'a Path,
    output: &'a Path,
    receiver: &'a Path,
}

impl<'a> Inputs<'a> {
    fn new(
        repo: &'a Repo,
        workspace: &'a Path,
        disk: &'a Path,
        placement: &'a Placement,
    ) -> Option<Self> {
        let absolute = match placement {
            Placement::Disk(_) => disk,
            Placement::DiskBuildDir(path, _)
            | Placement::Ram(path)
            | Placement::RamBuildDir(path) => path,
            Placement::Mixed => return None,
        };
        let output = disk.strip_prefix(&repo.top).ok()?;
        let workspace = workspace.strip_prefix(&repo.top).ok()?;
        if !output.starts_with(workspace)
            || output == workspace
            || output
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return None;
        }
        Some(Self {
            workspace,
            output,
            receiver: absolute,
        })
    }

    fn donors(&self, repo: &Repo) -> Option<(Vec<PathBuf>, Vec<u8>)> {
        let lock = matching::lockfile(&repo.top.join(self.workspace)).ok()?;
        let donors: Vec<_> = repo
            .worktrees()
            .ok()?
            .into_iter()
            .filter(|path| *path != repo.top)
            .filter(|path| {
                matching::lockfile(&path.join(self.workspace)).is_ok_and(|other| other == lock)
            })
            .collect();
        (!donors.is_empty()).then_some((donors, lock))
    }

    fn seed(&self, checkout: &Path, cache: Option<&Path>, expected: &Match<'_>) -> Option<String> {
        let disk = checkout.join(self.output);
        if let Some(cache) = cache
            && let Ok(ram) = seed::idle_donor(cache, checkout)
        {
            let donor = namespace_path(&ram.directory, &checkout.join(self.workspace), &disk);
            if let Some(note) = self.place(&donor, checkout, expected) {
                return Some(note);
            }
        }
        self.place(&disk, checkout, expected)
    }

    fn place(&self, donor: &Path, checkout: &Path, expected: &Match<'_>) -> Option<String> {
        if Instant::now() >= expected.deadline {
            return None;
        }
        let Placed {
            units,
            linked,
            copied,
        } = seed::place(donor, checkout, self.receiver, expected).ok()?;
        (units != 0).then(|| format!(
            "seeded {units} Cargo dependency unit(s) from {} ({linked} files linked, {copied} copied)",
            donor.display(),
        ))
    }
}
