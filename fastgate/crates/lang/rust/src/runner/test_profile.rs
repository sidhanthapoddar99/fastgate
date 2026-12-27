//! Override the fields of Cargo's default test profile across own crates, dependencies, and
//! named packages, leaving `build-override` and the project's named crate optimization levels
//! intact unless explicitly overridden.

mod plan;

use crate::inputs::{CargoSources, document};
use crate::metadata::{Query, profile as resolved_meta, runner as runner_meta};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::{DebugInfo, RustBuild, TestProfile};
use plan::{
    CrateGraph, Existing, FIELDS, Settings, render_profile_toml, selector_matches,
    validate_strict_packages,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Instant;
use toml::{Table, Value};

type Environment = BTreeMap<OsString, OsString>;

/// Cargo's profile of the tests' build, and the one of Clippy.
const TEST: &str = "test";
const DEV: &str = "dev";

/// Prepared Cargo profile inputs for a test build: an optional generated `--config <file>` path
/// and an optional `CARGO_INCREMENTAL` value (`"1"` or `"0"`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct PreparedProfile {
    pub config_arg: Option<String>,
    pub incremental_env: Option<&'static str>,
}

#[derive(Deserialize)]
struct Lockfile {
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize)]
struct LockPackage {
    name: String,
    version: String,
}

pub(super) fn prepare(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    metadata: &runner_meta::Metadata,
    compiler_cell: &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    deadline: Instant,
) -> fastgate_diag::Result<PreparedProfile> {
    let has_strict = !ctx.run.strict_profile_packages.is_empty();
    if build.profile.is_some() || (build.settings.profile.is_empty() && !has_strict) {
        return Ok(PreparedProfile::default());
    }
    let profile = &*build.settings.profile;
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let env = ctx.launcher.tool_environment(profile_environment);
    let current_lock = read_workspace_lock(&metadata.workspace_root, ctx.root);
    let current_lock_pkgs = current_lock.packages();
    let pkg_hits_ws = package_hits_workspace(profile, metadata, current_lock_pkgs);
    let needs_resolved = !profile.dependencies.is_empty() || pkg_hits_ws;

    let mut graph = if needs_resolved {
        let platforms = resolve_platforms(ctx, cwd, &env, compiler_cell);
        let resolved = resolved_metadata(ctx, build, &platforms, deadline)?;
        CrateGraph::from_resolved(&resolved)
    } else {
        CrateGraph::from_runner(metadata)
    };

    if has_strict {
        let (mut known, lock_notes) =
            collect_known_crates(ctx, metadata, current_lock_pkgs, &graph);
        if current_lock_pkgs.is_none() && !needs_resolved && has_unknown_strict(ctx, &known) {
            let platforms = resolve_platforms(ctx, cwd, &env, compiler_cell);
            let resolved = resolved_metadata(ctx, build, &platforms, deadline)?;
            graph = CrateGraph::from_resolved(&resolved);
            for c in &graph.crates {
                known.push((c.name.clone(), c.version.clone()));
            }
        }
        validate_strict_packages(&ctx.run.strict_profile_packages, &known, &lock_notes)?;
    }

    let incremental_env = profile
        .incremental
        .map(|on| if on { "1" } else { "0" })
        .filter(|_| {
            ctx.launcher
                .configured_environment("CARGO_INCREMENTAL")
                .is_none()
        });
    if profile.is_empty() {
        return Ok(PreparedProfile {
            config_arg: None,
            incremental_env,
        });
    }
    let config_arg = prepare_config(
        ctx.invocation_folder,
        cwd,
        &metadata.workspace_root,
        &env,
        profile,
        ctx.run.explicit_profile_debug,
        &graph,
    )
    .map_err(|why| super::incomplete(ctx, why))?;
    Ok(PreparedProfile {
        config_arg,
        incremental_env,
    })
}

/// Cargo settings that give each of `crates` in Clippy's profile what the tests' build gives it, as
/// `tests` says. `None` when the tests' build changes nothing there.
pub(crate) fn for_clippy(
    cwd: &Path,
    workspace: &Path,
    tests: &TestProfile,
    crates: impl IntoIterator<Item = (String, String)>,
) -> Result<Option<String>, String> {
    // A value for the dependencies alone leaves out those that only a build script needs, and Cargo
    // gives such a one a debug level only when something else needs it too.
    let debug = !matches!(tests.debug, None | Some(DebugInfo::Level(0)));
    if debug || !tests.dependencies.is_empty() {
        return Ok(None);
    }
    let env = std::env::vars_os();
    let env = env.filter(|(name, _)| name.to_str().is_some_and(profile_environment));
    let graph = CrateGraph::named(crates);
    config(cwd, workspace, &env.collect(), (tests, false), &graph, DEV)
}

fn package_hits_workspace(
    profile: &TestProfile,
    metadata: &runner_meta::Metadata,
    lock: Option<&[(String, String)]>,
) -> bool {
    if profile.package.is_empty() {
        return false;
    }
    let Some(lock) = lock else {
        return true;
    };
    profile.package.keys().any(|spec| {
        lock.iter().any(|(n, v)| selector_matches(spec, n, v))
            || metadata
                .packages
                .iter()
                .any(|p| selector_matches(spec, &p.name, &p.version))
    })
}

enum LockRead {
    Loaded(Vec<(String, String)>),
    Missing(PathBuf),
    Broken(PathBuf),
}

impl LockRead {
    fn packages(&self) -> Option<&[(String, String)]> {
        match self {
            Self::Loaded(pkgs) => Some(pkgs),
            Self::Missing(_) | Self::Broken(_) => None,
        }
    }
}

fn collect_known_crates(
    ctx: &RunCtx<'_>,
    metadata: &runner_meta::Metadata,
    current_lock: Option<&[(String, String)]>,
    graph: &CrateGraph,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut known: Vec<(String, String)> = graph
        .crates
        .iter()
        .map(|c| (c.name.clone(), c.version.clone()))
        .collect();
    for p in &metadata.packages {
        known.push((p.name.clone(), p.version.clone()));
    }
    if let Some(lock) = current_lock {
        known.extend(lock.iter().cloned());
    }
    let mut visited_dirs = BTreeSet::new();
    visited_dirs.insert(metadata.workspace_root.clone());
    let mut lock_notes = Vec::new();
    for manifest in &ctx.run.rust_manifests {
        let abs = if manifest.is_absolute() {
            manifest.clone()
        } else {
            ctx.root.join(manifest)
        };
        let Some(dir) = abs.parent() else {
            continue;
        };
        if !visited_dirs.insert(dir.to_path_buf()) {
            continue;
        }
        match read_workspace_lock(dir, ctx.root) {
            LockRead::Loaded(other_lock) => known.extend(other_lock),
            LockRead::Missing(path) => {
                lock_notes.push(format!("`{}` is missing", relative_path(ctx.root, &path)));
            }
            LockRead::Broken(path) => {
                lock_notes.push(format!(
                    "`{}` could not be read",
                    relative_path(ctx.root, &path)
                ));
            }
        }
    }
    (known, lock_notes)
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn has_unknown_strict(ctx: &RunCtx<'_>, known: &[(String, String)]) -> bool {
    ctx.run
        .strict_profile_packages
        .keys()
        .any(|spec| !known.iter().any(|(n, v)| selector_matches(spec, n, v)))
}

fn read_workspace_lock(start_dir: &Path, stop_root: &Path) -> LockRead {
    let mut dir = start_dir;
    loop {
        let candidate = dir.join("Cargo.lock");
        if candidate.is_file() {
            let Ok(text) = std::fs::read_to_string(&candidate) else {
                return LockRead::Broken(candidate);
            };
            let Ok(parsed) = toml::from_str::<Lockfile>(&text) else {
                return LockRead::Broken(candidate);
            };
            return LockRead::Loaded(
                parsed
                    .package
                    .into_iter()
                    .map(|p| (p.name, p.version))
                    .collect(),
            );
        }
        if dir == stop_root {
            return LockRead::Missing(start_dir.join("Cargo.lock"));
        }
        let Some(parent) = dir.parent() else {
            return LockRead::Missing(start_dir.join("Cargo.lock"));
        };
        dir = parent;
    }
}

fn resolve_platforms(
    ctx: &RunCtx<'_>,
    cwd: &Path,
    env: &Environment,
    compiler_cell: &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
) -> Vec<String> {
    let mut platforms = if let Some(target) = env
        .get(OsStr::new("CARGO_BUILD_TARGET"))
        .and_then(|v| v.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        vec![target.to_owned()]
    } else {
        let mut configured = Vec::new();
        let _ = CargoSources::default().collect(
            cwd,
            |key| env.get(OsStr::new(key)).cloned(),
            |_file, doc| {
                read_build_targets(doc, &mut configured);
                Ok(())
            },
        );
        configured
    };
    if let Some(host) = super::shared::host_triple(ctx, compiler_cell)
        && !platforms.iter().any(|p| p == &host)
    {
        platforms.push(host);
    }
    platforms
}

pub(super) fn read_build_targets(doc: &Value, out: &mut Vec<String>) {
    let Some(target) = doc.get("build").and_then(|b| b.get("target")) else {
        return;
    };
    match target {
        Value::String(s) if !s.is_empty() => {
            out.clear();
            out.push(s.clone());
        }
        Value::Array(items) => {
            let list: Vec<String> = items
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if !list.is_empty() {
                *out = list;
            }
        }
        _ => {}
    }
}

fn resolved_metadata(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    platforms: &[String],
    deadline: Instant,
) -> fastgate_diag::Result<resolved_meta::Metadata> {
    let query = Query {
        offline: false,
        resolve: true,
    };
    let mut args = vec!["cargo".to_owned()];
    args.extend(query.args(&build.manifest));
    let before_manifest = args.len() - 2;
    let filters = platforms
        .iter()
        .flat_map(|platform| ["--filter-platform".to_owned(), platform.clone()]);
    args.splice(before_manifest..before_manifest, filters);
    let result = super::shared::metadata(ctx, &args, deadline)?;
    super::cargo::log_lines(ctx, &result.stderr);
    if result.end.exit != Some(0) || result.end.killed {
        return Err(super::incomplete(
            ctx,
            "Cargo resolved metadata did not complete successfully",
        ));
    }
    serde_json::from_slice(&result.stdout).map_err(|why| {
        super::incomplete(
            ctx,
            format!("Cargo resolved metadata could not be read: {why}"),
        )
    })
}

fn prepare_config(
    folder: &Folder,
    cwd: &Path,
    workspace: &Path,
    env: &Environment,
    profile: &TestProfile,
    explicit_debug: bool,
    graph: &CrateGraph,
) -> Result<Option<String>, String> {
    let Some(text) = config(cwd, workspace, env, (profile, explicit_debug), graph, TEST)? else {
        return Ok(None);
    };
    // Targets of a group pass the same path to Cargo if and only if they have the same overrides.
    let hash = fastgate_base::hex::encode(Sha256::digest(text.as_bytes()));
    let name = format!(".cargo-test-profile-{hash}.toml");
    let path = folder.path().join(&name);
    let argument = path
        .to_str()
        .ok_or_else(|| format!("Cargo config path {} is not UTF-8", path.display()))?;
    folder.write_once(&name, text.as_bytes())?;
    Ok(Some(argument.to_owned()))
}

fn profile_environment(name: &str) -> bool {
    matches!(
        name,
        "CARGO_HOME" | "HOME" | "USERPROFILE" | "CARGO_BUILD_TARGET"
    ) || name.starts_with("CARGO_PROFILE_")
}

fn config(
    cwd: &Path,
    workspace: &Path,
    env: &Environment,
    (settings, explicit_debug): (&TestProfile, bool),
    graph: &CrateGraph,
    of: &'static str,
) -> Result<Option<String>, String> {
    let mut profiles = BTreeMap::new();
    let manifest = workspace.join("Cargo.toml");
    let doc = document(&manifest)?
        .ok_or_else(|| format!("Cargo manifest {} disappeared", manifest.display()))?;
    read_profiles(&manifest, &doc, false, &mut profiles)?;
    CargoSources::default()
        .collect(
            cwd,
            |key| env.get(OsStr::new(key)).cloned(),
            |file, doc| read_profiles(file, doc, true, &mut profiles),
        )?
        .ok_or("the target's environment places no Cargo home")?;
    // Debug off is fastgate's default, so only a debug level someone set can conflict with Cargo's
    // environment.
    let explicit = Settings::new(&TestProfile {
        debug: settings.debug.filter(|_| explicit_debug),
        ..settings.clone()
    })?;
    let existing = selectors(&profiles, env, &explicit, graph, of)?;
    render_profile_toml(&Settings::new(settings)?, &existing, graph, of)
}

#[derive(Default)]
struct Profile {
    inherits: Option<String>,
    packages: Existing,
    /// Selectors defined in Cargo config files (not `Cargo.toml`), where Cargo honors exact-case
    /// `CARGO_PROFILE_<P>_PACKAGE_<sel>_<FIELD>` environment variables.
    config_packages: BTreeSet<String>,
}

fn read_profiles(
    file: &Path,
    doc: &Value,
    from_config: bool,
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
            for (selector, pkg_val) in table(file, &format!("{key}.package"), packages)? {
                let pkg_fields = table(file, &format!("{key}.package.{selector}"), pkg_val)?;
                if from_config {
                    profile.config_packages.insert(selector.clone());
                }
                let entry = profile.packages.entry(selector.clone()).or_default();
                let fields = FIELDS.iter().map(|field| field.name);
                entry.extend(fields.filter(|name| pkg_fields.contains_key(*name)));
            }
        }
    }
    Ok(())
}

fn table<'a>(file: &Path, key: &str, value: &'a Value) -> Result<&'a Table, String> {
    value
        .as_table()
        .ok_or_else(|| format!("Cargo {key} in {} must be a table", file.display()))
}

/// Collects every package selector Cargo already applies along the inheritance chain of the profile
/// `of` and which profile fields each selector sets.
fn selectors(
    profiles: &BTreeMap<String, Profile>,
    env: &Environment,
    explicit: &Settings,
    graph: &CrateGraph,
    of: &str,
) -> Result<Existing, String> {
    let mut seen = BTreeSet::new();
    let mut packages = Existing::new();
    let mut next = Some(of);
    while let Some(name) = next {
        if !seen.insert(name) {
            return Err(format!("Cargo profile inheritance cycle at {name}"));
        }
        let prefix = format!("CARGO_PROFILE_{}_", environment_word(name));
        let profile = profiles.get(name);
        if let Some(profile) = profile {
            reject_conflicting_package_env(
                env,
                &prefix,
                &profile.config_packages,
                explicit,
                graph,
            )?;
            for (sel, fields) in &profile.packages {
                packages.entry(sel.clone()).or_default().extend(fields);
            }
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

/// How Cargo spells a profile's or a field's name in an environment variable.
fn environment_word(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// Cargo reads `CARGO_PROFILE_<P>_PACKAGE_<sel>_<FIELD>` only when `[profile.<p>.package.<sel>]`
/// exists in a Cargo config file with that exact case-sensitive selector string. Refuse only that
/// active form, and only when fastgate explicitly sets a key for the same crate and field.
fn reject_conflicting_package_env(
    env: &Environment,
    prefix: &str,
    config_packages: &BTreeSet<String>,
    explicit: &Settings,
    graph: &CrateGraph,
) -> Result<(), String> {
    for sel in config_packages {
        for field in &FIELDS {
            let suffix = environment_word(field.name);
            let key = format!("{prefix}PACKAGE_{sel}_{suffix}");
            if env.contains_key(OsStr::new(&key)) && explicit.covers(sel, field, graph) {
                return Err(format!(
                    "Cargo profile variable `{key}` conflicts with fastgate's `{}` setting for `{sel}`",
                    field.name
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
