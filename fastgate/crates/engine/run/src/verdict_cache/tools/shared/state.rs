//! State-file discovery and guarded stamping for shared and post-run tool-probe verification.
//!
//! Every path and every symlink hop along its parents is checked against
//! [`fastgate_base::forbidden`] before any metadata or content read.

use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Toolchain override files rustup checks walking up from `cwd`.
const RUST_TOOLCHAIN_FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

/// Mise configuration and idiomatic version files checked walking up from `cwd`.
const MISE_CONFIG_FILES: [&str; 18] = [
    "mise.toml",
    ".mise.toml",
    "mise.local.toml",
    ".mise.local.toml",
    ".tool-versions",
    ".mise/config.toml",
    ".config/mise.toml",
    ".config/mise/config.toml",
    ".mise/conf.d",
    ".config/mise/conf.d",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".node-version",
    ".nvmrc",
    ".python-version",
    ".ruby-version",
    ".go-version",
    ".java-version",
];

/// Mise environment overrides that change which config files or directories mise loads.
const MISE_OVERRIDE_ENVS: [&str; 7] = [
    "MISE_ENV",
    "MISE_CONFIG_DIR",
    "MISE_OVERRIDE_CONFIG_FILENAMES",
    "MISE_OVERRIDE_TOOL_VERSIONS_FILENAMES",
    "MISE_SYSTEM_CONFIG_FILE",
    "MISE_CEILING_PATHS",
    "MISE_IGNORED_CONFIG_PATHS",
];

/// Maximum symlink hops followed while checking a path's parents and target.
const MAX_LINK_HOPS: usize = 40;

/// Resolves `path` component by component, rejecting any component or symlink target that matches
/// [`fastgate_base::forbidden`] before stating or opening it. Returns `Some(resolved)` for a safe
/// existing or non-existent path, or `None` on forbidden paths, link loops, or unreadable links.
pub(super) fn resolve_guarded(path: &Path) -> Option<PathBuf> {
    if fastgate_base::forbidden(path) {
        return None;
    }
    let mut pending: Vec<std::ffi::OsString> = Vec::new();
    let mut base = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => base.push(p.as_os_str()),
            Component::RootDir => base.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => pending.push("..".into()),
            Component::Normal(part) => pending.push(part.to_os_string()),
        }
    }
    pending.reverse();
    let mut hops = 0usize;
    let mut absent_tail = false;
    while let Some(part) = pending.pop() {
        if part == ".." {
            base.pop();
            continue;
        }
        base.push(&part);
        if fastgate_base::forbidden(&base) {
            return None;
        }
        if absent_tail {
            continue;
        }
        match std::fs::symlink_metadata(&base) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                absent_tail = true;
            }
            Err(_) => return None,
            Ok(meta) if meta.file_type().is_symlink() => {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return None;
                }
                let target = std::fs::read_link(&base).ok()?;
                if fastgate_base::forbidden(&target) {
                    return None;
                }
                base.pop();
                let mut rest = Vec::new();
                if target.is_absolute() {
                    base.clear();
                }
                for comp in target.components() {
                    match comp {
                        Component::Prefix(p) => base.push(p.as_os_str()),
                        Component::RootDir => base.push(comp.as_os_str()),
                        Component::CurDir => {}
                        Component::ParentDir => rest.push(std::ffi::OsString::from("..")),
                        Component::Normal(p) => rest.push(p.to_os_string()),
                    }
                }
                rest.reverse();
                pending.extend(rest);
            }
            Ok(_) => {}
        }
    }
    (!fastgate_base::forbidden(&base)).then_some(base)
}

pub(super) fn stamp_existing(path: &Path) -> Option<Identity> {
    let resolved = resolve_guarded(path)?;
    Identity::of_plain_file(&resolved)
}

pub(super) fn stamp_optional(path: &Path) -> Option<(PathBuf, Option<Identity>)> {
    let resolved = resolve_guarded(path)?;
    match std::fs::symlink_metadata(&resolved) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some((path.to_owned(), None)),
        Ok(meta) if meta.is_file() => Identity::from_path(&resolved, &meta)
            .ok()
            .map(|id| (path.to_owned(), Some(id))),
        _ => None,
    }
}

pub(super) fn append_manager_state(
    program: &str,
    cwd: &Path,
    launched: &BTreeMap<String, String>,
    files: &mut Vec<(PathBuf, Option<Identity>)>,
) -> Option<()> {
    let stem = Path::new(program).file_stem().and_then(OsStr::to_str)?;
    if stem.eq_ignore_ascii_case("mise") {
        files.extend(mise_state_files(cwd, launched)?);
        Some(())
    } else if stem.eq_ignore_ascii_case("rustup") {
        files.extend(rust_state_files(cwd, launched)?);
        Some(())
    } else {
        None
    }
}

pub(super) fn rust_state_files(
    cwd: &Path,
    launched: &BTreeMap<String, String>,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    let mut files = Vec::new();
    for folder in cwd.ancestors() {
        let mut found = false;
        for name in RUST_TOOLCHAIN_FILES {
            let stamped = stamp_optional(&folder.join(name))?;
            found |= stamped.1.is_some();
            files.push(stamped);
        }
        if found {
            break;
        }
    }
    let rustup_home = fastgate_base::env::lookup(launched, "RUSTUP_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            fastgate_base::env::lookup(launched, "HOME")
                .or_else(|| fastgate_base::env::lookup(launched, "USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".rustup"))
        });
    if let Some(home) = rustup_home {
        files.push(stamp_optional(&home.join("settings.toml"))?);
    }
    Some(files)
}

/// Mise config files walking up from `cwd` plus the user's explicit/global mise config.
pub(super) fn mise_state_files(
    cwd: &Path,
    launched: &BTreeMap<String, String>,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    if MISE_OVERRIDE_ENVS
        .iter()
        .any(|name| fastgate_base::env::lookup(launched, name).is_some_and(|v| !v.is_empty()))
    {
        return None;
    }
    let mut files = Vec::new();
    for folder in cwd.ancestors() {
        for name in MISE_CONFIG_FILES {
            files.push(stamp_optional(&folder.join(name))?);
        }
    }
    if let Some(cfg) =
        fastgate_base::env::lookup(launched, "MISE_CONFIG_FILE").filter(|v| !v.is_empty())
    {
        files.push(stamp_optional(Path::new(cfg))?);
    }
    let global = fastgate_base::env::lookup(launched, "MISE_GLOBAL_CONFIG_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            fastgate_base::env::lookup(launched, "XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(|dir| PathBuf::from(dir).join("mise").join("config.toml"))
        })
        .or_else(|| {
            fastgate_base::env::lookup(launched, "HOME")
                .or_else(|| fastgate_base::env::lookup(launched, "USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| {
                    PathBuf::from(home)
                        .join(".config")
                        .join("mise")
                        .join("config.toml")
                })
        });
    if let Some(path) = global {
        files.push(stamp_optional(&path)?);
        if let Some(parent) = path.parent() {
            files.push(stamp_optional(&parent.join("conf.d"))?);
        }
    }
    Some(files)
}

pub(super) fn metadata_manifests(
    query: &ToolQuery,
    answer: &str,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    #[derive(Deserialize)]
    struct MetadataView {
        workspace_root: PathBuf,
        packages: Vec<PackageView>,
    }
    #[derive(Deserialize)]
    struct PackageView {
        manifest_path: PathBuf,
    }
    let view: MetadataView = serde_json::from_str(answer).ok()?;
    let mut paths = BTreeSet::new();
    paths.insert(view.workspace_root.join("Cargo.toml"));
    for package in view.packages {
        paths.insert(package.manifest_path);
    }
    for pair in query.args.windows(2) {
        if pair[0] == "--manifest-path" {
            paths.insert(PathBuf::from(&pair[1]));
        }
    }
    paths
        .into_iter()
        .map(|path| stamp_existing(&path).map(|id| (path, Some(id))))
        .collect()
}
