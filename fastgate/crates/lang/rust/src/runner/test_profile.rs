//! Override the fields of Cargo's default test profile, including its existing package tables.

use crate::inputs::{CargoSources, document};
use fastgate_run::contract::RunCtx;
use fastgate_run::folder::Folder;
use fastgate_workspace::config::{RustBuild, TestProfile};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use toml::{Table, Value};

type Environment = BTreeMap<OsString, OsString>;

pub(super) fn prepare(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    workspace: &Path,
) -> fastgate_diag::Result<Option<String>> {
    if build.profile.is_some() || build.settings.profile.is_empty() {
        return Ok(None);
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let env = ctx.launcher.tool_environment(profile_environment);
    prepare_config(
        ctx.invocation_folder,
        cwd,
        workspace,
        &env,
        build.settings.profile,
    )
    .map(Some)
    .map_err(|why| super::incomplete(ctx, why))
}

fn prepare_config(
    folder: &Folder,
    cwd: &Path,
    workspace: &Path,
    env: &Environment,
    profile: TestProfile,
) -> Result<String, String> {
    let text = config(cwd, workspace, env, profile)?;
    // Targets of a group pass the same path to Cargo if and only if they have the same overrides.
    let hash = fastgate_base::hex::encode(Sha256::digest(text.as_bytes()));
    let name = format!(".cargo-test-profile-{hash}.toml");
    let path = folder.path().join(&name);
    let argument = path
        .to_str()
        .ok_or_else(|| format!("Cargo config path {} is not UTF-8", path.display()))?;
    folder.write_once(&name, text.as_bytes())?;
    Ok(argument.to_owned())
}

fn profile_environment(name: &str) -> bool {
    matches!(name, "CARGO_HOME" | "HOME" | "USERPROFILE") || name.starts_with("CARGO_PROFILE_")
}

fn config(
    cwd: &Path,
    workspace: &Path,
    env: &Environment,
    settings: TestProfile,
) -> Result<String, String> {
    let mut profiles = BTreeMap::new();
    let manifest = workspace.join("Cargo.toml");
    let doc = document(&manifest)?
        .ok_or_else(|| format!("Cargo manifest {} disappeared", manifest.display()))?;
    read_profiles(&manifest, &doc, &mut profiles)?;
    CargoSources::default()
        .collect(
            cwd,
            |key| env.get(OsStr::new(key)).cloned(),
            |file, doc| read_profiles(file, doc, &mut profiles),
        )?
        .ok_or("the target's environment places no Cargo home")?;
    let packages = selectors(&profiles, env)?;
    let mut test = Table::try_from(settings).map_err(|why| why.to_string())?;
    if !packages.is_empty() {
        let packages = packages
            .into_iter()
            .map(|selector| (selector, Value::Table(test.clone())))
            .collect();
        test.insert("package".into(), Value::Table(packages));
    }
    let profile = Table::from_iter([("test".into(), Value::Table(test))]);
    toml::to_string(&Table::from_iter([(
        "profile".into(),
        Value::Table(profile),
    )]))
    .map_err(|why| why.to_string())
}

#[derive(Default)]
struct Profile {
    inherits: Option<String>,
    packages: BTreeSet<String>,
}

fn read_profiles(
    file: &Path,
    doc: &Value,
    profiles: &mut BTreeMap<String, Profile>,
) -> Result<(), String> {
    let Some(profile) = doc.get("profile") else {
        return Ok(());
    };
    for (name, value) in table(file, "profile", profile)? {
        let key = format!("profile.{name}");
        let fields = table(file, &key, value)?;
        let profile = profiles.entry(name.clone()).or_default();
        if let Some(parent) = fields.get("inherits") {
            profile.inherits = Some(
                parent
                    .as_str()
                    .filter(|parent| !parent.is_empty())
                    .ok_or_else(|| {
                        format!(
                            "Cargo {key}.inherits in {} must name a profile",
                            file.display()
                        )
                    })?
                    .to_owned(),
            );
        }
        if let Some(packages) = fields.get("package") {
            profile.packages.extend(
                table(file, &format!("{key}.package"), packages)?
                    .keys()
                    .cloned(),
            );
        }
    }
    Ok(())
}

fn table<'a>(file: &Path, key: &str, value: &'a Value) -> Result<&'a Table, String> {
    value
        .as_table()
        .ok_or_else(|| format!("Cargo {key} in {} must be a table", file.display()))
}

/// Only selectors Cargo already applies are eligible, so the generated config never promotes
/// a package over an existing build override.
fn selectors(
    profiles: &BTreeMap<String, Profile>,
    env: &Environment,
) -> Result<BTreeSet<String>, String> {
    let mut seen = BTreeSet::new();
    let mut packages = BTreeSet::new();
    let mut next = Some("test");
    while let Some(name) = next {
        if !seen.insert(name) {
            return Err(format!("Cargo profile inheritance cycle at {name}"));
        }
        let prefix = format!(
            "CARGO_PROFILE_{}_",
            name.to_ascii_uppercase().replace('-', "_")
        );
        reject_package_env(env, &prefix)?;
        let profile = profiles.get(name);
        if let Some(profile) = profile {
            packages.extend(profile.packages.iter().cloned());
        }
        let inherits = format!("{prefix}INHERITS");
        next = if let Some(parent) = env.get(OsStr::new(&inherits)) {
            Some(
                parent
                    .to_str()
                    .ok_or_else(|| format!("{inherits} is not UTF-8"))
                    .and_then(|parent| {
                        if parent.is_empty() {
                            Err(format!("{inherits} must name a nonempty Cargo profile"))
                        } else {
                            Ok(parent)
                        }
                    })?,
            )
        } else {
            profile
                .and_then(|profile| profile.inherits.as_deref())
                .or(match name {
                    "test" => Some("dev"),
                    "bench" => Some("release"),
                    _ => None,
                })
        };
    }
    Ok(packages)
}

fn reject_package_env(env: &Environment, prefix: &str) -> Result<(), String> {
    let package = format!("{prefix}PACKAGE");
    if let Some(key) = env.keys().filter_map(|key| key.to_str()).find(|key| {
        key.strip_prefix(&package)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('_'))
    }) {
        return Err(format!(
            "cannot recover a Cargo package selector from {key}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
