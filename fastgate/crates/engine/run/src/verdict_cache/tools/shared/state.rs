//! State-file discovery and stamping for shared and post-run tool-probe verification.
//!
//! Every path is checked against [`fastgate_base::forbidden`] before any metadata or content read.

use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Toolchain override files rustup checks walking up from `cwd`.
const RUST_TOOLCHAIN_FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

/// Mise configuration files checked walking up from `cwd`.
const MISE_CONFIG_FILES: [&str; 5] = [
    "mise.toml",
    ".mise.toml",
    "mise.local.toml",
    ".mise.local.toml",
    ".tool-versions",
];

pub(super) fn stamp_existing(path: &Path) -> Option<Identity> {
    if fastgate_base::forbidden(path) {
        return None;
    }
    Identity::of_plain_file(path)
}

pub(super) fn stamp_optional(path: &Path) -> Option<(PathBuf, Option<Identity>)> {
    if fastgate_base::forbidden(path) {
        return None;
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some((path.to_owned(), None)),
        Ok(meta) if meta.is_file() => Identity::from_path(path, &meta)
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
    } else if stem.eq_ignore_ascii_case("rustup") {
        files.extend(rust_state_files(cwd, launched)?);
    }
    Some(())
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

/// Mise config files walking up from `cwd` plus the user's global mise config.
pub(super) fn mise_state_files(
    cwd: &Path,
    launched: &BTreeMap<String, String>,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    let mut files = Vec::new();
    for folder in cwd.ancestors() {
        for name in MISE_CONFIG_FILES {
            files.push(stamp_optional(&folder.join(name))?);
        }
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
    }
    Some(files)
}

pub(super) fn go_env_files(answer: &str) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    let parsed: serde_json::Value = serde_json::from_str(answer).ok()?;
    let Some(goenv) = parsed.get("GOENV").and_then(serde_json::Value::as_str) else {
        return Some(Vec::new());
    };
    if goenv.is_empty() {
        return Some(Vec::new());
    }
    Some(vec![stamp_optional(Path::new(goenv))?])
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
