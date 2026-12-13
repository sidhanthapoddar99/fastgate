//! Parsing Cargo JSON stdout messages for first-party (`path+file://`) compile artifacts and
//! build scripts.

use serde::Deserialize;
use std::path::PathBuf;

/// One first-party message extracted from Cargo's JSON stream.
#[derive(Debug)]
pub(super) enum FirstPartyMessage {
    Artifact {
        package_id: String,
        manifest_path: PathBuf,
        target_name: String,
        target_kind: Vec<String>,
        profile_test: bool,
        features: Vec<String>,
        filenames: Vec<PathBuf>,
        fresh: bool,
    },
    BuildScript {
        package_id: String,
        out_dir: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(tag = "reason")]
enum CargoMsg {
    #[serde(rename = "compiler-artifact")]
    Artifact {
        package_id: String,
        manifest_path: PathBuf,
        target: TargetMsg,
        profile: ProfileMsg,
        #[serde(default)]
        features: Vec<String>,
        #[serde(default)]
        filenames: Vec<PathBuf>,
        #[serde(default)]
        fresh: bool,
    },
    #[serde(rename = "build-script-executed")]
    BuildScript {
        package_id: String,
        out_dir: PathBuf,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct TargetMsg {
    name: String,
    #[serde(default)]
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct ProfileMsg {
    #[serde(default)]
    test: bool,
}

/// The folder that a build script of any package wrote to, as Cargo names it and resolved.
pub(super) fn script_outputs(line: &[u8]) -> impl Iterator<Item = PathBuf> {
    #[derive(Deserialize)]
    struct Executed {
        out_dir: PathBuf,
    }
    let named = line
        .starts_with(br#"{"reason":"build-script-executed""#)
        .then(|| serde_json::from_slice::<Executed>(line).ok())
        .flatten()
        .map(|executed| executed.out_dir);
    let resolved = named
        .as_deref()
        .and_then(|dir| fastgate_base::path::canonical(dir).ok());
    named.into_iter().chain(resolved)
}

/// Parses a Cargo JSON stdout line and returns a first-party message if it represents a
/// `compiler-artifact` or `build-script-executed` for a `path+file://` package.
pub(super) fn parse_message(line: &[u8]) -> Option<FirstPartyMessage> {
    if !line.windows(12).any(|w| w == b"path+file://") {
        return None;
    }
    match serde_json::from_slice::<CargoMsg>(line).ok()? {
        CargoMsg::Artifact {
            package_id,
            manifest_path,
            target,
            profile,
            features,
            filenames,
            fresh,
        } if is_first_party_id(&package_id) => Some(FirstPartyMessage::Artifact {
            package_id,
            manifest_path,
            target_name: target.name,
            target_kind: target.kind,
            profile_test: profile.test,
            features,
            filenames,
            fresh,
        }),
        CargoMsg::BuildScript {
            package_id,
            out_dir,
        } if is_first_party_id(&package_id) => Some(FirstPartyMessage::BuildScript {
            package_id,
            out_dir,
        }),
        _ => None,
    }
}

pub(super) fn is_first_party_id(package_id: &str) -> bool {
    package_id.starts_with("path+file://") || package_id.contains("(path+file://")
}

/// Extracts the absolute package root directory from a Cargo `path+file://...` package ID.
pub(super) fn package_root_from_id(package_id: &str) -> Option<PathBuf> {
    let url = if let Some(rest) = package_id.strip_prefix("path+file://") {
        rest.split('#').next()?
    } else if let Some((_, rest)) = package_id.split_once("(path+file://") {
        rest.strip_suffix(')')?
    } else {
        return None;
    };
    let decoded = percent_decode(url);
    #[cfg(windows)]
    let decoded = decoded
        .strip_prefix('/')
        .filter(|s| s.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(&decoded)
        .to_owned();
    let path = PathBuf::from(decoded);
    Some(fastgate_base::path::canonical(&path).unwrap_or(path))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const REPORT_LIMIT: usize = 20;

impl super::Session {
    pub(super) fn flush_pending_build_scripts(&mut self) {
        let pending = std::mem::take(&mut self.pending_build_scripts);
        for msg in pending {
            let Ok(loc) = self.locate(&msg) else {
                self.compiled_msgs.push(msg);
                continue;
            };
            let prior = super::state::load_unit(&self.build_dir, &loc.unit_key);
            if let Some(rec) = &prior {
                self.prior_invoked.insert(loc.unit_key.clone(), rec.invoked);
            }
            if self.build_script_ran(&loc, prior.as_ref()) {
                self.ran_build_script_pkgs.insert(loc.package_root.clone());
                self.call_compiled.insert(loc.unit_key.clone(), loc);
            } else {
                self.check_fresh_unit(loc, prior.as_ref());
            }
        }
    }

    fn build_script_ran(
        &self,
        loc: &super::locate::UnitLocation,
        prior: Option<&super::state::UnitRecord>,
    ) -> bool {
        let Some(invoked) = super::state::read_mtime(&loc.invoked_path) else {
            return false;
        };
        if self.emptied.contains(&loc.unit_key) {
            let non_empty = loc
                .hash_file
                .as_deref()
                .is_some_and(super::deps::hash_file_non_empty);
            return self.emptied_at.is_some_and(|mark| invoked >= mark) && non_empty;
        }
        if self.compiled_invoked.get(&loc.unit_key) == Some(&invoked)
            || prior.is_some_and(|rec| rec.invoked == invoked)
        {
            return false;
        }
        self.call_mark.is_some_and(|mark| invoked >= mark)
    }

    /// Builds the capped report (at most 20 files and 20 units, with exact totals) when the guard
    /// detected any untrusted fresh units or stale dependents.
    pub(crate) fn report(
        &self,
        project_root: &std::path::Path,
    ) -> Option<fastgate_diag::StaleBuildGuard> {
        if self.flagged_units.is_empty() && self.flagged_files.is_empty() {
            return None;
        }
        let all_files: std::collections::BTreeSet<String> = self
            .flagged_files
            .iter()
            .map(|entry| {
                std::path::Path::new(entry)
                    .strip_prefix(project_root)
                    .or_else(|_| std::path::Path::new(entry).strip_prefix(&self.workspace_root))
                    .map_or_else(|_| entry.clone(), |rel| rel.display().to_string())
            })
            .collect();
        let total_files = all_files.len();
        let total_units = self.flagged_units.len();
        Some(fastgate_diag::StaleBuildGuard {
            files: all_files.into_iter().take(REPORT_LIMIT).collect(),
            total_files,
            units: self
                .flagged_units
                .iter()
                .take(REPORT_LIMIT)
                .cloned()
                .collect(),
            total_units,
            retried: self.retried,
        })
    }
}

/// Resolves Cargo's `(target_dir, build_dir)` for a Rust build, respecting RAM placement,
/// `fastgate.toml` `target-dir`, and `.cargo/config.toml` `build.build-dir`.
pub(crate) fn output_dirs(
    ctx: &fastgate_run::contract::RunCtx<'_>,
    settings: &fastgate_workspace::config::RustBuild,
    metadata: &crate::metadata::runner::Metadata,
) -> (PathBuf, PathBuf) {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let target_dir = if let Some(fastgate_run::placement::Placement::Ram(path)) = ctx.placement {
        path.clone()
    } else if let Some(dir) = &settings.target_dir {
        cwd.join(dir)
    } else {
        metadata.target_directory.clone()
    };
    let build_dir = if let Some(lane) = crate::runner::args::build_dir_override(ctx, settings) {
        lane
    } else {
        match &metadata.build_directory {
            Some(bd) if bd != &metadata.target_directory => bd.clone(),
            _ => target_dir.clone(),
        }
    };
    (target_dir, build_dir)
}

const MAX_RUSTC_INFO_BYTES: usize = 512 * 1024;

/// Snapshot of Cargo's `.rustc_info.json` identity and cached `rustc -vV` stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RustcInfoSnap {
    pub path: PathBuf,
    pub stat: fastgate_base::fs::inspect::Identity,
    pub version_stdout: Option<String>,
}

/// Reads Cargo's `.rustc_info.json` from `build_dir` (or `target_dir`) when present.
pub(super) fn read_rustc_info(
    build_dir: &std::path::Path,
    target_dir: &std::path::Path,
) -> Option<RustcInfoSnap> {
    let candidate = build_dir.join(".rustc_info.json");
    let path = if candidate.is_file() {
        candidate
    } else {
        let fallback = target_dir.join(".rustc_info.json");
        if fallback.is_file() {
            fallback
        } else {
            return None;
        }
    };
    let super::discover::PreCallEntry::File { stat, .. } = super::discover::probe_pre_call(&path)
    else {
        return None;
    };
    let bytes = fastgate_base::fs::regular::read(&path, MAX_RUSTC_INFO_BYTES)
        .ok()
        .flatten()?;
    let version_stdout = parse_rustc_info_version(&bytes);
    Some(RustcInfoSnap {
        path,
        stat,
        version_stdout,
    })
}

fn parse_rustc_info_version(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Info {
        outputs: std::collections::BTreeMap<String, Output>,
    }
    #[derive(Deserialize)]
    struct Output {
        success: bool,
        stdout: String,
    }
    let info: Info = serde_json::from_slice(bytes).ok()?;
    info.outputs.into_values().find_map(|out| {
        (out.success && out.stdout.contains("commit-hash:") && !out.stdout.trim().is_empty())
            .then_some(out.stdout)
    })
}
