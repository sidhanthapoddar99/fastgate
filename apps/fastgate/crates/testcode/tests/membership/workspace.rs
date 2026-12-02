use super::modules::{self, Check};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct WorkspaceManifest {
    workspace: Workspace,
}

#[derive(Deserialize)]
struct Workspace {
    members: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Manifest {
    package: Package,
    #[serde(default)]
    test: Vec<Harness>,
}

#[derive(Deserialize)]
struct Package {
    autotests: Option<bool>,
    #[serde(default)]
    metadata: Metadata,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Metadata {
    #[serde(default)]
    integration_tests: IntegrationTests,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct IntegrationTests {
    #[serde(default)]
    fixture_data: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Harness {
    path: Option<PathBuf>,
    test: Option<bool>,
    #[serde(default)]
    required_features: Vec<String>,
}

pub(super) fn unregistered(root: &Path) -> Check<Vec<String>> {
    let manifest: WorkspaceManifest = read_manifest(root)?;
    let mut unregistered = Vec::new();
    for member in manifest.workspace.members {
        let crate_dir = root.join(&member);
        let manifest: Manifest = read_manifest(&crate_dir)?;
        if manifest.package.autotests == Some(false) {
            for source in unregistered_sources(&crate_dir, manifest)? {
                unregistered.push(member.join(source).display().to_string());
            }
        }
    }
    unregistered.sort();
    Ok(unregistered)
}

fn read_manifest<T: serde::de::DeserializeOwned>(root: &Path) -> Check<T> {
    let path = root.join("Cargo.toml");
    let text = modules::read(&path)?;
    toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn unregistered_sources(root: &Path, manifest: Manifest) -> Check<Vec<PathBuf>> {
    let mut sources = BTreeSet::new();
    let mut reached = BTreeSet::new();
    rust_sources(root, Path::new("tests"), &mut sources)?;
    for target in manifest.test {
        if target.test == Some(false) || !target.required_features.is_empty() {
            continue;
        }
        let entry = target
            .path
            .ok_or_else(|| format!("{}: expected an explicit [[test]] path", root.display()))?;
        modules::walk_harness(root, &entry, &sources, &mut reached)?;
    }
    for fixture in manifest.package.metadata.integration_tests.fixture_data {
        if !sources.remove(&fixture) || reached.contains(&fixture) {
            return Err(format!(
                "{}: fixture-data must name an existing standalone Rust source under tests/",
                root.join(fixture).display()
            ));
        }
    }
    Ok(sources.difference(&reached).cloned().collect())
}

fn rust_sources(root: &Path, dir: &Path, paths: &mut BTreeSet<PathBuf>) -> Check<()> {
    let directory = root.join(dir);
    if dir == Path::new("tests") {
        let info = std::fs::symlink_metadata(&directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        if !info.is_dir() {
            return Err(format!(
                "{}: expected a plain test directory",
                directory.display()
            ));
        }
    }
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
        let kind = entry
            .file_type()
            .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        let relative = dir.join(entry.file_name());
        if kind.is_symlink() {
            return Err(format!(
                "{}: symlink in explicit integration-test tree",
                entry.path().display()
            ));
        }
        if kind.is_dir() {
            rust_sources(root, &relative, paths)?;
        } else if relative.extension().is_some_and(|ext| ext == "rs") {
            if !kind.is_file() {
                return Err(format!(
                    "{}: expected a regular Rust source",
                    entry.path().display()
                ));
            }
            paths.insert(relative);
        }
    }
    Ok(())
}
