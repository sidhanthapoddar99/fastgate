//! State-file discovery and guarded stamping for shared and post-run tool-probe verification.
//!
//! Every path and every symlink hop along its parents is checked against
//! [`fastgate_base::forbidden`] before any metadata or content read.

use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::path::resolve_guarded;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Toolchain override files rustup checks walking up from `cwd`.
const RUST_TOOLCHAIN_FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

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
