//! Placement of the native Cargo outputs of one run target.

mod cargo_config;
pub(crate) mod seed;
pub(crate) mod studio;

pub use seed::ENABLE as SEED_ENV;

use fastgate_config::{Run, RunKind};
use sha2::{Digest, Sha256};
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use cargo_config::{BUILD, Config, TARGET, TARGET_CONFIG};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    Disk(String),
    DiskBuildDir(PathBuf, &'static str),
    Ram(PathBuf),
    RamBuildDir(PathBuf),
    Mixed,
}

impl Placement {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Disk(_) | Self::DiskBuildDir(_, _) => "disk",
            Self::Ram(_) => "ram",
            Self::RamBuildDir(_) => "ram-build-dir",
            Self::Mixed => "mixed",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Disk(reason) => Some(reason),
            Self::DiskBuildDir(_, reason) => Some(reason),
            Self::Ram(_) | Self::Mixed => None,
            Self::RamBuildDir(_) => Some("the target explicitly keeps its final output on disk"),
        }
    }

    /// Cargo CLI overrides affect this invocation without reaching the tests it runs.
    pub(crate) fn cargo_command(&self, mut args: Vec<String>) -> Vec<String> {
        let flags = match self {
            Self::Disk(_) | Self::Mixed => return args,
            Self::Ram(path) => vec!["--target-dir".into(), path.to_string_lossy().into_owned()],
            Self::RamBuildDir(path) | Self::DiskBuildDir(path, _) => {
                let value = toml::Value::String(path.to_string_lossy().into_owned());
                vec!["--config".into(), format!("build.build-dir={value}")]
            }
        };
        let before_harness = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        args.splice(before_harness..before_harness, flags);
        args
    }
}

pub fn native(root: &Path, run: &Run) -> bool {
    matches!(run.kind, RunKind::CargoTest(_) | RunKind::Nextest(_)) || studio::applies(root, run)
}

/// The exact Cargo target/build directories. Cargo home and the workspace itself are inputs.
pub(crate) fn recording_outputs(root: &Path, run: &Run) -> Result<Vec<PathBuf>, String> {
    let Some((manifest, explicit)) = native_settings(run) else {
        return Ok(Vec::new());
    };
    if !run.wrap.is_empty() {
        return Err("the configured wrapper controls its own Cargo environment".into());
    }
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let workspace = workspace(cwd, manifest)?;
    let config = Config::read(cwd, &run.env)?;
    let home = config.home.clone();
    let mut paths = config.paths(cwd, &workspace, explicit)?;
    paths.retain(|path| {
        Some(path) != home.as_ref() && path != &workspace && path != cwd && path != root
    });
    Ok(paths)
}

/// Known disk outputs of this run, even when admission may place them on tmpfs later.
pub fn disk_paths(root: &Path, run: &Run) -> Result<Vec<PathBuf>, String> {
    let cwd = run.cwd.as_deref().unwrap_or(root);
    if let Some((manifest, explicit)) = native_settings(run) {
        // Let the runner report a missing or invalid manifest through its usual result.
        let workspace = workspace(cwd, manifest)
            .unwrap_or_else(|_| cwd.join(manifest).parent().unwrap_or(cwd).to_path_buf());
        let inherited = cargo_config::env(&run.env, cargo_config::TEMP);
        let mut config = Config::read(cwd, &run.env)?;
        let configured_temp = config.temporary_path(inherited.is_some() && run.wrap.is_empty())?;
        let mut paths = config.paths(cwd, &workspace, explicit)?;
        paths.extend(
            inherited
                .filter(|value| !value.is_empty())
                .map(|value| cwd.join(value)),
        );
        paths.extend(configured_temp);
        paths.extend([workspace, cwd.to_path_buf()]);
        return Ok(paths);
    }
    let mut paths = output_env(cwd, |key| run.env.get(key).map(std::ffi::OsString::from));
    paths.extend(run.cwd.iter().cloned());
    if matches!(run.kind, RunKind::Go(_)) {
        paths.extend(crate::go_test::cache::Source::disk_path(cwd, &run.env));
    }
    if let Some((workspace, expected)) = studio::disk_path(root, run) {
        let mut config = Config::read(cwd, &run.env)?;
        // The Studio shell can replace its environment before it reaches Cargo.
        paths.extend(config.temporary_path(false)?);
        paths.extend(config.paths(cwd, &workspace, None)?);
        paths.push(expected);
    }
    Ok(paths)
}

fn native_settings(run: &Run) -> Option<(&str, Option<&str>)> {
    let build = rust_build(run)?;
    Some((&build.manifest, build.target_dir.as_deref()))
}

fn rust_build(run: &Run) -> Option<&fastgate_config::RustBuild> {
    match &run.kind {
        RunKind::Nextest(n) => Some(&n.build),
        RunKind::CargoTest(c) => Some(&c.build),
        _ => None,
    }
}

fn workspace(root: &Path, manifest: &str) -> Result<PathBuf, String> {
    crate::nextest::workspace::root_of(root, manifest)
        .map_err(|error| format!("the Cargo workspace could not be found: {error:?}"))?
        .canonicalize()
        .map_err(|error| error.to_string())
}

pub fn output_env(
    root: &Path,
    from_config: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    [TARGET, BUILD, TARGET_CONFIG, "CARGO_HOME", "TMPDIR"]
        .into_iter()
        .filter_map(|key| from_config(key).or_else(|| std::env::var_os(key)))
        .filter(|value| !value.is_empty())
        .map(|value| root.join(value))
        .collect()
}

pub(crate) fn placement(root: &Path, run: &Run, cache: Result<&Path, &str>) -> Placement {
    let Some((manifest, output)) = native_settings(run) else {
        return Placement::Disk("this runner has no managed native Cargo entry".into());
    };
    let result = cache
        .map_err(str::to_owned)
        .and_then(|cache| select(root, run, manifest, output, cache));
    result.unwrap_or_else(Placement::Disk)
}

pub(crate) fn retained_placement(root: &Path, run: &Run, reason: &'static str) -> Placement {
    let Some((manifest, output)) = native_settings(run) else {
        return Placement::Disk("this runner has no managed native Cargo entry".into());
    };
    let result = cargo_output(root, run, manifest, output).and_then(|paths| {
        let mut repo = fastgate_git::Repo::open(&paths.checkout).map_err(|error| error.cause)?;
        repo.prefix.clear();
        if !repo.ignores("target/").map_err(|error| error.cause)? {
            return Err("Git does not ignore the checkout's target directory".into());
        }
        let key = namespace_key(&paths.workspace, &paths.original);
        fastgate_queue::builds::sweep::retained_build_dir(&repo.top, &key)
            .map(|path| Placement::DiskBuildDir(path, reason))
            .map_err(|error| {
                format!("the retained Cargo build directory could not be opened: {error}")
            })
    });
    result.unwrap_or_else(Placement::Disk)
}

fn select(
    root: &Path,
    run: &Run,
    manifest: &str,
    output: Option<&str>,
    cache: &Path,
) -> Result<Placement, String> {
    let paths = cargo_output(root, run, manifest, output)?;
    let target = namespace(cache, &paths.workspace, &paths.original)?;
    if output.is_some() {
        Ok(Placement::RamBuildDir(target))
    } else {
        Ok(Placement::Ram(target))
    }
}

struct CargoOutput {
    checkout: PathBuf,
    workspace: PathBuf,
    original: PathBuf,
}

fn cargo_output(
    root: &Path,
    run: &Run,
    manifest: &str,
    output: Option<&str>,
) -> Result<CargoOutput, String> {
    if !run.wrap.is_empty() {
        return Err("the configured wrapper controls its own Cargo environment".into());
    }
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let config = Config::read(cwd, &run.env)?;
    if config.custom() {
        return Err("Cargo already has an explicit directory or compiler target override".into());
    }
    let checkout = root.canonicalize().map_err(|e| e.to_string())?;
    let workspace = workspace(cwd, manifest)?;
    if !workspace.starts_with(&checkout) {
        return Err("the Cargo workspace is outside its checkout".into());
    }
    let original = config
        .paths(cwd, &workspace, output)?
        .into_iter()
        .next()
        .ok_or("Cargo's target directory could not be resolved")?;
    Ok(CargoOutput {
        checkout,
        workspace,
        original,
    })
}

/// Namespace by physical workspace and the output it had already selected.
pub(crate) fn namespace(root: &Path, workspace: &Path, output: &Path) -> Result<PathBuf, String> {
    let path = namespace_path(root, workspace, output);
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    if !path.symlink_metadata().is_ok_and(|info| info.is_dir()) || path.to_str().is_none() {
        return Err("the admitted Cargo target directory could not be verified".into());
    }
    Ok(path)
}

fn namespace_path(root: &Path, workspace: &Path, output: &Path) -> PathBuf {
    root.join(namespace_key(workspace, output))
}

fn namespace_key(workspace: &Path, output: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(output.as_os_str().as_encoded_bytes());
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_config::{CargoTest, CargoTestScope, RustBuild};
    use std::collections::BTreeMap;
    use std::fs;

    fn runner() -> Run {
        Run {
            prepare_output: None,
            reader_build_cache: Vec::new(),
            kind: RunKind::CargoTest(CargoTest {
                build: RustBuild {
                    manifest: "Cargo.toml".into(),
                    manifest_declared: "Cargo.toml".into(),
                    packages: vec![],
                    features: vec![],
                    target_dir: None,
                    profile: None,
                    targets: Default::default(),
                },
                run_ignored: Default::default(),
                threads: None,
                scope: CargoTestScope::Doc,
            }),
            cwd: None,
            wrap: vec![],
            env: BTreeMap::new(),
            budget: None,
            needs: vec![],
            timeout: fastgate_config::DEFAULT_TIMEOUT,
        }
    }

    #[test]
    fn a_disk_fallback_probes_the_cargo_configured_output_filesystems() {
        let input = tempfile::tempdir().expect("checkout");
        let external = tempfile::tempdir_in("/dev/shm").expect("another output mount");
        let root = input.path();
        fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
        fs::create_dir(root.join(".cargo")).expect("Cargo config");
        let target = external.path().join("final");
        let cargo_home = external.path().join("cargo-home");
        fs::write(
            root.join(".cargo/external.toml"),
            format!("[build]\ntarget-dir = {:?}\n", target),
        )
        .expect("included target");
        fs::write(
            root.join(".cargo/config.toml"),
            r#"
include = ["external.toml"]
[build]
build-dir = "{cargo-cache-home}/temporary/{workspace-path-hash}"
"#,
        )
        .expect("selected Cargo config");
        let mut run = runner();
        run.env.insert(
            "CARGO_HOME".into(),
            cargo_home.to_string_lossy().into_owned(),
        );
        let output = disk_paths(root, &run).expect("resolved");
        assert!(output.contains(&target));
        assert!(output.contains(&cargo_home));
        assert!(!output.contains(&root.join("target")));
        let intermediate = output
            .iter()
            .find(|path| path.starts_with(cargo_home.join("temporary")))
            .expect("resolved build-dir");
        assert_eq!(
            intermediate
                .strip_prefix(cargo_home.join("temporary"))
                .expect("hash")
                .components()
                .count(),
            2
        );
        let ram = root.join("ram");
        fs::create_dir(&ram).expect("RAM fixture");
        assert!(matches!(
            placement(root, &run, Ok(&ram)),
            Placement::Disk(_)
        ));
    }

    #[test]
    fn cargo_tmpdir_options_use_the_values_config_location_and_force() {
        let tree = tempfile::tempdir().expect("checkout");
        let root = tree.path();
        let config = root.join(".cargo");
        fs::create_dir_all(config.join("includes")).expect("Cargo config");
        fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
        fs::write(
            config.join("includes/temp.toml"),
            "[env.TMPDIR]\nvalue = 'compiler-tmp'\nrelative = true\n",
        )
        .expect("lower priority value");
        let main = config.join("config.toml");
        let write_config = |force| {
            fs::write(
                &main,
                format!("include = ['includes/temp.toml']\n[env.TMPDIR]\nforce = {force}\n",),
            )
            .expect("Cargo config")
        };
        let mut run = runner();
        let inherited = root.join("ordinary-tmp");
        run.env
            .insert("TMPDIR".into(), inherited.to_string_lossy().into());
        let configured = config.join("compiler-tmp");
        write_config(false);
        assert!(
            !disk_paths(root, &run)
                .expect("optional override")
                .contains(&configured)
        );
        write_config(true);
        let paths = disk_paths(root, &run).expect("forced override");
        assert!(paths.contains(&inherited));
        assert!(paths.contains(&configured));
        fs::write(&main, "[env.TMPDIR]\nvalue = 'from-cwd'\nforce = true\n")
            .expect("uncertain path");
        assert!(
            disk_paths(root, &run)
                .expect_err("unknown producer cwd")
                .contains("unverified")
        );
    }

    #[test]
    fn cargo_output_admission_uses_its_configured_working_directory() {
        let tree = tempfile::tempdir().expect("checkout");
        let root = tree.path();
        let cwd = root.join("runner");
        let config = cwd.join(".cargo");
        fs::create_dir_all(&config).expect("runner Cargo config");
        let manifest = root.join("Cargo.toml");
        fs::write(&manifest, "[package]\nname = 'fixture'\n").expect("workspace manifest");
        fs::write(
            config.join("config.toml"),
            "[build]\ntarget-dir = 'artifacts'\n[env.TMPDIR]\nvalue = 'scratch'\nforce = true\nrelative = true\n",
        ).expect("runner config");
        let mut run = runner();
        run.cwd = Some(cwd.clone());
        let RunKind::CargoTest(cargo) = &mut run.kind else {
            unreachable!()
        };
        cargo.build.manifest = manifest.to_str().expect("manifest path").to_owned();
        cargo.build.manifest_declared = manifest;
        let paths = disk_paths(root, &run).expect("disk paths");
        assert!(paths.contains(&cwd));
        assert!(paths.contains(&cwd.join("artifacts")));
        assert!(paths.contains(&cwd.join("scratch")));
    }

    #[test]
    fn the_native_settings_are_applied_only_after_a_cache_is_admitted() {
        let tree = tempfile::tempdir().expect("tree");
        let root = tree.path();
        fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
        let cache = root.join("tmpfs-fixture");
        fs::create_dir(&cache).expect("cache");
        let mut run = runner();

        let args = || {
            vec![
                "cargo".into(),
                "test".into(),
                "--".into(),
                "--ignored".into(),
            ]
        };
        assert_eq!(
            placement(root, &run, Err("disabled")).cargo_command(args()),
            args()
        );
        let placed = placement(root, &run, Ok(&cache));
        let command = placed.cargo_command(args());
        assert_eq!(command[2], "--target-dir");
        assert!(Path::new(&command[3]).starts_with(&cache));
        assert_eq!(&command[4..], &["--", "--ignored"]);
        assert_eq!(placed, placement(root, &run, Ok(&cache)));
        let RunKind::CargoTest(settings) = &mut run.kind else {
            unreachable!()
        };
        settings.build.target_dir = Some("final".into());
        let command = placement(root, &run, Ok(&cache)).cargo_command(args());
        assert_eq!(command[2], "--config");
        assert!(command[3].starts_with("build.build-dir="));
        run.env.insert(BUILD.into(), "/some/custom/target".into());
        assert_eq!(
            placement(root, &run, Ok(&cache)).cargo_command(args()),
            args()
        );
    }
}
