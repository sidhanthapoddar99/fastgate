//! Placement of the native Cargo outputs of one run target.

pub(crate) mod studio;

use fast_gate_config::{Run, RunKind};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

const TARGET: &str = "CARGO_TARGET_DIR";
const BUILD: &str = "CARGO_BUILD_BUILD_DIR";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    Disk(String),
    Ram(PathBuf),
    RamBuildDir(PathBuf),
    Mixed,
}

impl Placement {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Disk(_) => "disk",
            Self::Ram(_) => "ram",
            Self::RamBuildDir(_) => "ram-build-dir",
            Self::Mixed => "mixed",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Disk(reason) => Some(reason),
            Self::Ram(_) | Self::Mixed => None,
            Self::RamBuildDir(_) => Some("the target explicitly keeps its final output on disk"),
        }
    }

    pub(crate) fn environment(&self) -> Vec<(String, String)> {
        match self {
            Self::Disk(_) | Self::Mixed => Vec::new(),
            Self::Ram(path) => [TARGET, BUILD]
                .into_iter()
                .map(|key| (key.into(), path.to_string_lossy().into_owned()))
                .collect(),
            Self::RamBuildDir(path) => vec![(BUILD.into(), path.to_string_lossy().into_owned())],
        }
    }
}

pub fn native(root: &Path, run: &Run) -> bool {
    matches!(run.kind, RunKind::CargoTest(_) | RunKind::Nextest(_)) || studio::applies(root, run)
}

/// Known disk outputs of this run, even when admission may place them on tmpfs later.
pub fn disk_paths(root: &Path, run: &Run) -> Vec<PathBuf> {
    let mut paths = output_env(root, |key| run.env.get(key).map(std::ffi::OsString::from));
    match &run.kind {
        RunKind::CargoTest(test) => {
            paths.extend(cargo_outputs(root, &test.manifest, &test.target_dir))
        }
        RunKind::Nextest(test) => {
            paths.extend(cargo_outputs(root, &test.manifest, &test.target_dir))
        }
        _ => {}
    }
    paths.extend(studio::disk_path(root, run));
    paths
}

pub fn output_env(
    root: &Path,
    from_config: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    [
        TARGET,
        BUILD,
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_HOME",
        "TMPDIR",
    ]
    .into_iter()
    .filter_map(|key| from_config(key).or_else(|| std::env::var_os(key)))
    .filter(|value| !value.is_empty())
    .map(|value| root.join(value))
    .collect()
}

fn cargo_outputs(root: &Path, manifest: &str, target: &Option<String>) -> Vec<PathBuf> {
    let workspace =
        crate::nextest::workspace::root_of(root, manifest).unwrap_or_else(|_| root.to_path_buf());
    let target = target
        .as_ref()
        .map_or_else(|| workspace.join("target"), |dir| root.join(dir));
    vec![workspace, target]
}

pub(crate) fn placement(root: &Path, run: &Run, cache: Result<&Path, &str>) -> Placement {
    let (manifest, output) = match &run.kind {
        RunKind::Nextest(n) => (&n.manifest, n.target_dir.as_deref()),
        RunKind::CargoTest(c) => (&c.manifest, c.target_dir.as_deref()),
        _ => return Placement::Disk("this runner has no managed native Cargo entry".into()),
    };
    let result = cache
        .map_err(str::to_owned)
        .and_then(|cache| select(root, run, manifest, output, cache));
    result.unwrap_or_else(Placement::Disk)
}

fn select(
    root: &Path,
    run: &Run,
    manifest: &str,
    output: Option<&str>,
    cache: &Path,
) -> Result<Placement, String> {
    if !run.wrap.is_empty() {
        return Err("the configured wrapper controls its own Cargo environment".into());
    }
    if has_override(run) || cargo_config_is_custom(root)? {
        return Err("Cargo already has an explicit directory or compiler target override".into());
    }
    let checkout = root.canonicalize().map_err(|e| e.to_string())?;
    let workspace = crate::nextest::workspace::root_of(root, manifest)
        .map_err(|e| format!("the Cargo workspace could not be found: {e:?}"))?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !workspace.starts_with(&checkout) {
        return Err("the Cargo workspace is outside its checkout".into());
    }
    let original = output.map_or_else(|| workspace.join("target"), |path| root.join(path));
    let target = namespace(cache, &workspace, &original)?;
    if output.is_some() {
        Ok(Placement::RamBuildDir(target))
    } else {
        Ok(Placement::Ram(target))
    }
}

/// Namespace by physical workspace and the output it had already selected.
pub(crate) fn namespace(root: &Path, workspace: &Path, output: &Path) -> Result<PathBuf, String> {
    let mut digest = Sha256::new();
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(output.as_os_str().as_encoded_bytes());
    let key: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let path = root.join(key);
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

fn has_override(run: &Run) -> bool {
    [
        TARGET,
        BUILD,
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_TARGET",
    ]
    .into_iter()
    .any(|key| run.env.contains_key(key) || std::env::var_os(key).is_some())
}

/// A project or Cargo home that explicitly routes outputs or selects another target owns that
/// layout. Inspect only Cargo's configuration files.
fn cargo_config_is_custom(cwd: &Path) -> Result<bool, String> {
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    let configs = cwd.ancestors().map(|dir| dir.join(".cargo")).chain(home);
    for folder in configs {
        match folder.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        }
        for name in ["config", "config.toml"] {
            if overrides(&folder.join(name))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn overrides(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc: toml::Value = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(doc.get("include").is_some()
        || doc.get("build").is_some_and(|build| {
            ["target", "target-dir", "build-dir"]
                .into_iter()
                .any(|key| build.get(key).is_some())
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::CargoTest;
    use std::collections::BTreeMap;

    #[test]
    fn the_native_settings_are_applied_only_after_a_cache_is_admitted() {
        let tree = tempfile::tempdir().expect("tree");
        let root = tree.path();
        fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
        let cache = root.join("tmpfs-fixture");
        fs::create_dir(&cache).expect("cache");
        let mut run = Run {
            kind: RunKind::CargoTest(CargoTest {
                manifest: "Cargo.toml".into(),
                packages: vec![],
                features: vec![],
                run_ignored: Default::default(),
                target_dir: None,
                profile: None,
                threads: None,
                selection: fast_gate_config::CargoTestSelection::Doc,
            }),
            wrap: vec![],
            env: BTreeMap::new(),
            budget: None,
            needs: vec![],
            timeout: fast_gate_config::DEFAULT_TIMEOUT,
        };
        assert!(
            placement(root, &run, Err("disabled"))
                .environment()
                .is_empty()
        );
        let placed = placement(root, &run, Ok(&cache));
        let env = placed.environment();
        assert_eq!(env.len(), 2, "{placed:?}");
        assert_eq!(env[0].1, env[1].1);
        assert_eq!(placed, placement(root, &run, Ok(&cache)));
        let RunKind::CargoTest(settings) = &mut run.kind else {
            unreachable!()
        };
        settings.target_dir = Some("final".into());
        let env = placement(root, &run, Ok(&cache)).environment();
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, BUILD);
        run.env.insert(BUILD.into(), "/some/custom/target".into());
        assert!(placement(root, &run, Ok(&cache)).environment().is_empty());
    }
}
