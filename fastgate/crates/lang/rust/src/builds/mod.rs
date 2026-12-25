//! Placement of the native Cargo outputs of one run target: on disk where Cargo puts them, in a
//! RAM directory the run was admitted to, or in a build lane the run holds.

mod cargo_config;
pub mod group;
pub mod lane;
pub mod notes;
pub mod old;
pub mod outside;
pub mod turn;
pub(crate) mod workspace;

use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RunKind};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use cargo_config::{BUILD, Config, TARGET, TARGET_CONFIG};

/// Makes one folder below the build cache, or says why it could not.
pub type Entry<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// The command line with Cargo's CLI override for a RAM placement or a lane, before the harness's
/// own arguments, so it affects this invocation without reaching the tests it runs.
pub fn cargo_command(placement: &Placement, mut args: Vec<String>) -> Vec<String> {
    let chosen = match placement {
        Placement::Ram(path) => vec!["--target-dir".into(), path.to_string_lossy().into_owned()],
        Placement::Lane(lane) => lane::cargo_args(lane),
        Placement::Disk(_) | Placement::Mixed => return args,
    };
    let before_harness = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    args.splice(before_harness..before_harness, chosen);
    args
}

/// Whether the run builds with Cargo, so its outputs have a managed placement.
pub fn native(run: &Run) -> bool {
    rust_build(run).is_some()
}

/// Known disk outputs of a Rust run, even when admission may place them on tmpfs later; `None`
/// for a run of another runner.
pub fn disk_paths(root: &Path, run: &Run) -> Option<Result<Vec<PathBuf>, String>> {
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let (manifest, explicit) = native_settings(run)?;
    Some(native_disk_paths(cwd, run, manifest, explicit))
}

fn native_disk_paths(
    cwd: &Path,
    run: &Run,
    manifest: &str,
    explicit: Option<&str>,
) -> Result<Vec<PathBuf>, String> {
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
    Ok(paths)
}

/// Names the folder that every Cargo build of `runs` locks in the checkout at `root`, or `None` when
/// they use several or it is not known. Two runs with one name wait for each other's builds. What a
/// wrap does with the folder is not known, so its words are part of the name.
pub fn locked_folder(root: &Path, runs: &[&Run]) -> Option<String> {
    // Most targets of a project say the same, and each answer reads Cargo's files.
    let mut runs = runs.to_vec();
    runs.dedup_by(|a, b| {
        let profile = |run| rust_build(run).map(|build| &build.profile);
        (&a.cwd, &a.env, &a.wrap) == (&b.cwd, &b.env, &b.wrap)
            && (native_settings(a), profile(a)) == (native_settings(b), profile(b))
    });
    let names = runs.iter().map(|run| {
        let (manifest, explicit) = native_settings(run)?;
        let cwd = run.cwd.as_deref().unwrap_or(root);
        let paths = Config::read(cwd, &run.env).ok().and_then(|config| {
            let workspace = workspace(cwd, manifest).ok()?;
            config.build_paths(cwd, &workspace, explicit).ok()
        });
        let profile = match rust_build(run)?.profile.as_deref() {
            None | Some("dev" | "test") => "debug",
            Some("bench") => "release",
            Some(name) => name,
        };
        let folder = paths?.pop()?.join(profile);
        let words = std::iter::once(folder.to_str()?).chain(run.wrap.iter().map(String::as_str));
        serde_json::to_string(&words.collect::<Vec<_>>()).ok()
    });
    let mut names = names.collect::<Option<Vec<_>>>()?;
    names.dedup();
    names.pop().filter(|_| names.is_empty())
}

fn native_settings(run: &Run) -> Option<(&str, Option<&str>)> {
    let build = rust_build(run)?;
    Some((&build.manifest, build.target_dir.as_deref()))
}

fn rust_build(run: &Run) -> Option<&fastgate_workspace::config::RustBuild> {
    match &run.kind {
        RunKind::Rust(test) => Some(&test.build),
        _ => None,
    }
}

fn workspace(root: &Path, manifest: &str) -> Result<PathBuf, String> {
    workspace::root_of(root, manifest)
        .map_err(|error| format!("the Cargo workspace could not be found: {error}"))
        .and_then(|found| fastgate_base::path::canonical(found).map_err(|error| error.to_string()))
}

/// The output, home and temporary folders Cargo's variables name, from the run's own settings or
/// else fastgate's environment, relative to `root`.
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

/// Where the run's Cargo outputs go: the RAM build cache or the lane the run has, when Cargo's own
/// settings leave the choice to fastgate, else disk with the reason. `entry` makes a folder below
/// a RAM cache the way the home makes its own entries.
pub fn placement(root: &Path, run: &Run, cache: &Placement, entry: Entry) -> Placement {
    if !native(run) {
        return Placement::Disk("this runner has no managed native Cargo entry".into());
    }
    let placed = match cache {
        Placement::Ram(cache) => free_choice(root, run).and_then(|(config, workspace)| {
            let cwd = run.cwd.as_deref().unwrap_or(root);
            let original = config
                .paths(cwd, &workspace, None)?
                .into_iter()
                .next()
                .ok_or("Cargo's target directory could not be resolved")?;
            namespace(cache, &workspace, &original, entry).map(Placement::Ram)
        }),
        Placement::Lane(_) => free_choice(root, run).map(|_| cache.clone()),
        Placement::Disk(_) | Placement::Mixed => Ok(cache.clone()),
    };
    placed.unwrap_or_else(Placement::Disk)
}

/// Cargo's configuration and the workspace of a Cargo target whose settings leave its output
/// folder to fastgate, or why they do not.
fn free_choice(root: &Path, run: &Run) -> Result<(Config, PathBuf), String> {
    let (manifest, output) = native_settings(run).ok_or("the target does not build with Cargo")?;
    if output.is_some() {
        return Err("the target declares its own Cargo target directory".into());
    }
    if !run.wrap.is_empty() {
        return Err("the configured wrapper controls its own Cargo environment".into());
    }
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let config = Config::read(cwd, &run.env)?;
    if config.custom() {
        return Err("Cargo already has an explicit directory or compiler target override".into());
    }
    let checkout = fastgate_base::path::canonical(root).map_err(|e| e.to_string())?;
    let workspace = workspace(cwd, manifest)?;
    if !workspace.starts_with(&checkout) {
        return Err("the Cargo workspace is outside its checkout".into());
    }
    Ok((config, workspace))
}

/// Namespace by physical workspace and the output it had already selected.
fn namespace(
    root: &Path,
    workspace: &Path,
    output: &Path,
    entry: Entry,
) -> Result<PathBuf, String> {
    let path = root.join(namespace_key(workspace, output));
    if path.to_str().is_none() {
        return Err("the admitted Cargo target directory is not UTF-8".into());
    }
    entry(&path)?;
    if !path.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return Err("the admitted Cargo target directory could not be verified".into());
    }
    Ok(path)
}

fn namespace_key(workspace: &Path, output: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(output.as_os_str().as_encoded_bytes());
    fastgate_base::hex::encode(digest.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{RustBuild, RustTest};
    use std::collections::BTreeMap;
    use std::fs;

    /// A folder on another filesystem than the checkout: Linux's shared-memory tmpfs. Other
    /// platforms have no such mount ready, and the path rules under test do not read the mount,
    /// so there it is an ordinary temporary folder.
    pub(super) fn other_filesystem() -> std::io::Result<tempfile::TempDir> {
        if cfg!(target_os = "linux") {
            tempfile::tempdir_in("/dev/shm")
        } else {
            tempfile::tempdir()
        }
    }

    fn made(path: &Path) -> Result<(), String> {
        fs::create_dir_all(path).map_err(|error| error.to_string())
    }

    pub(super) fn runner() -> Run {
        Run {
            skips: Vec::new(),
            database: None,
            resources: Vec::new(),
            requests: Default::default(),
            connections_per_case: None,
            resource_env: Default::default(),
            kind: RunKind::Rust(RustTest {
                build: RustBuild {
                    manifest: "Cargo.toml".into(),
                    manifest_declared: "Cargo.toml".into(),
                    packages: vec![],
                    features: vec![],
                    target_dir: None,
                    profile: None,
                    settings: Default::default(),
                    targets: Default::default(),
                    group: None,
                },
                case_prefixes: Vec::new(),
                names: Default::default(),
                flags: Vec::new(),
                run_ignored: Default::default(),
                parallel: true,
                data_readers: None,
                doc_only: true,
                filter: None,
                case_wrap: Vec::new(),
            }),
            cwd: None,
            wrap: vec![],
            env: BTreeMap::new(),
            budget: None,
            needs: vec![],
            timeout: fastgate_workspace::config::DEFAULT_TIMEOUT,
            settings: Default::default(),
            strict_profile_packages: Default::default(),
            explicit_profile_debug: false,
            rust_manifests: Default::default(),
        }
    }

    #[test]
    fn a_disk_fallback_probes_the_cargo_configured_output_filesystems() {
        let input = tempfile::tempdir().expect("checkout");
        let external = other_filesystem().expect("another output mount");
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
        let output = disk_paths(root, &run)
            .expect("a Rust run")
            .expect("resolved");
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
            placement(root, &run, &Placement::Ram(ram), &made),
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
                .expect("a Rust run")
                .expect("optional override")
                .contains(&configured)
        );
        write_config(true);
        let paths = disk_paths(root, &run)
            .expect("a Rust run")
            .expect("forced override");
        assert!(paths.contains(&inherited));
        assert!(paths.contains(&configured));
        fs::write(&main, "[env.TMPDIR]\nvalue = 'from-cwd'\nforce = true\n")
            .expect("uncertain path");
        assert!(
            disk_paths(root, &run)
                .expect("a Rust run")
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
        let RunKind::Rust(cargo) = &mut run.kind else {
            unreachable!()
        };
        cargo.build.manifest = manifest.to_str().expect("manifest path").to_owned();
        cargo.build.manifest_declared = manifest;
        let paths = disk_paths(root, &run)
            .expect("a Rust run")
            .expect("disk paths");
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
        let ram = Placement::Ram(cache.clone());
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
            cargo_command(
                &placement(root, &run, &Placement::Disk("disabled".into()), &made),
                args()
            ),
            args()
        );
        let placed = placement(root, &run, &ram, &made);
        let command = cargo_command(&placed, args());
        assert_eq!(command[2], "--target-dir");
        assert!(Path::new(&command[3]).starts_with(&cache));
        assert_eq!(&command[4..], &["--", "--ignored"]);
        assert_eq!(placed, placement(root, &run, &ram, &made));
        let RunKind::Rust(settings) = &mut run.kind else {
            unreachable!()
        };
        settings.build.target_dir = Some("final".into());
        assert_eq!(
            cargo_command(&placement(root, &run, &ram, &made), args()),
            args()
        );
        let RunKind::Rust(settings) = &mut run.kind else {
            unreachable!()
        };
        settings.build.target_dir = None;
        run.env.insert(BUILD.into(), "/some/custom/target".into());
        assert_eq!(
            cargo_command(&placement(root, &run, &ram, &made), args()),
            args()
        );
    }
}

#[cfg(test)]
mod cargo_placement_tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn independent_nested_cargo_fixtures_keep_their_own_targets() {
        let fixture = super::tests::other_filesystem().expect("fixture tmpfs");
        let root = fixture.path();
        for (name, source) in [
            (
                "first",
                "#[test] fn first() { println!(\"proof-of-first\"); }",
            ),
            (
                "second",
                "#[test] fn second() { println!(\"proof-of-second\"); }",
            ),
        ] {
            let nested = root.join(name);
            fs::create_dir_all(nested.join("src")).expect("nested crate");
            fs::write(
                nested.join("Cargo.toml"),
                "[package]\nname = 'same-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
            )
            .expect("nested manifest");
            fs::write(nested.join("src/lib.rs"), source).expect("nested sources");
        }
        fs::create_dir(root.join("src")).expect("outer sources");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = 'outer-fixture'\nedition = '2024'\n",
        )
        .expect("outer manifest");
        fs::write(
            root.join("src/lib.rs"),
            r#"
#[test]
fn nested_cargo() {
    use std::{path::Path, process::Command};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["first", "second"] {
        let nested = root.join(name);
        let output = Command::new(env!("CARGO"))
            .args(["test", "--offline", "--quiet", "--", "--nocapture"])
            .current_dir(&nested)
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("proof-of-{name}")));
        assert!(nested.join("target/debug").is_dir(), "nested Cargo used a foreign target");
    }
}
"#,
        )
        .expect("code that invokes both nested workers");
        let ram = root.join("ram").join("outer");
        let base = ["cargo", "test", "--offline", "--quiet"]
            .map(String::from)
            .to_vec();
        let argv = cargo_command(&Placement::Ram(ram.clone()), base);
        let output = Command::new(env!("CARGO"))
            .args(&argv[1..])
            .current_dir(root)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .output()
            .expect("outer Cargo");
        assert!(output.status.success(), "{output:?}");
        assert!(
            ram.join("debug").is_dir(),
            "the outer target uses the admitted placement"
        );
    }
}
