//! The completed Cargo units that can be matched to a recorded Clippy invocation.

use serde::{Deserialize, Deserializer};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

mod size;

/// This is Cargo's report, which must still be matched to recorded compiler processes and files.
#[derive(Debug)]
pub struct CargoInventory {
    pub workspace: PathBuf,
    pub target_dir: PathBuf,
    pub artifacts: Vec<CargoArtifact>,
    pub build_scripts: Vec<CargoBuildScript>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CargoArtifact {
    pub package_id: String,
    pub manifest_path: PathBuf,
    pub target: CargoTarget,
    pub profile: CargoProfile,
    pub features: BTreeSet<String>,
    #[serde(rename = "filenames")]
    pub outputs: Vec<PathBuf>,
    pub executable: Option<PathBuf>,
    /// Older reports can omit this flag. An omitted flag gives no evidence of a rebuild or reuse.
    pub fresh: Option<bool>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CargoTarget {
    pub name: String,
    pub kind: Vec<String>,
    pub crate_types: Vec<String>,
    #[serde(rename = "src_path")]
    pub source: PathBuf,
    pub edition: String,
    pub doc: bool,
    pub doctest: bool,
    pub test: bool,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CargoProfile {
    pub opt_level: String,
    pub debuginfo: CargoDebuginfo,
    pub debug_assertions: bool,
    pub overflow_checks: bool,
    pub test: bool,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum CargoDebuginfo {
    Level(u8),
    Named(String),
    Unset,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CargoBuildScript {
    pub package_id: String,
    pub out_dir: PathBuf,
    pub linked_libs: Vec<String>,
    pub linked_paths: Vec<String>,
    pub cfgs: Vec<String>,
    #[serde(rename = "env", deserialize_with = "environment_names")]
    pub env_names: BTreeSet<String>,
}

fn environment_names<'de, D: Deserializer<'de>>(input: D) -> Result<BTreeSet<String>, D::Error> {
    let environment = Vec::<(String, String)>::deserialize(input)?;
    let count = environment.len();
    let names: BTreeSet<_> = environment.into_iter().map(|(name, _)| name).collect();
    if names.len() != count
        || names
            .iter()
            .any(|name| name.is_empty() || name.contains(['\0', '=']))
    {
        return Err(serde::de::Error::custom(
            "invalid Cargo build script environment",
        ));
    }
    Ok(names)
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum Event {
    CompilerArtifact(CargoArtifact),
    CompilerMessage,
    BuildScriptExecuted(CargoBuildScript),
    BuildFinished { success: bool },
}

impl CargoInventory {
    pub(crate) fn read(
        stdout: &str,
        workspace: &Path,
        target_dir: &Path,
        allowance: usize,
    ) -> Option<(Self, usize)> {
        if !absolute(workspace) || !absolute(target_dir) {
            return None;
        }
        let mut inventory = Self {
            workspace: workspace.to_owned(),
            target_dir: target_dir.to_owned(),
            artifacts: Vec::new(),
            build_scripts: Vec::new(),
        };
        let mut bytes = inventory.header_bytes();
        let mut lines = stdout.lines().filter(|line| !line.trim().is_empty());
        while let Some(line) = lines.next() {
            let event = serde_json::from_str(line).ok()?;
            match event {
                Event::CompilerArtifact(artifact) if artifact.complete() => {
                    charge(&mut bytes, artifact.retained_bytes(), allowance)?;
                    inventory.artifacts.push(artifact);
                }
                Event::BuildScriptExecuted(script)
                    if !script.package_id.is_empty() && absolute(&script.out_dir) =>
                {
                    charge(&mut bytes, script.retained_bytes(), allowance)?;
                    inventory.build_scripts.push(script);
                }
                Event::CompilerMessage => {}
                Event::BuildFinished { success }
                    if success && lines.next().is_none() && bytes <= allowance =>
                {
                    return Some((inventory, bytes));
                }
                _ => return None,
            }
        }
        None
    }
}

impl CargoArtifact {
    fn complete(&self) -> bool {
        !self.package_id.is_empty()
            && !self.target.name.is_empty()
            && !self.target.edition.is_empty()
            && !self.target.kind.is_empty()
            && !self.target.crate_types.is_empty()
            && absolute(&self.manifest_path)
            && absolute(&self.target.source)
            && self.outputs.iter().all(|path| absolute(path))
            && self.executable.as_deref().is_none_or(absolute)
    }
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::RootDir))
        && !path.as_os_str().as_encoded_bytes().contains(&0)
}

fn charge(bytes: &mut usize, extra: usize, allowance: usize) -> Option<()> {
    *bytes = bytes.checked_add(extra)?;
    (*bytes <= allowance).then_some(())
}

#[cfg(test)]
mod tests;
