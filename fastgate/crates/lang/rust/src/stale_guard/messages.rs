//! Parsing Cargo JSON stdout messages for first-party (`path+file://`) compile artifacts and
//! build scripts.

use super::locate::UnitLocation;
use super::state::{self, UnitRecord};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One message of Cargo's JSON stream that names a unit.
#[derive(Debug, Deserialize)]
#[serde(tag = "reason")]
pub(super) enum FirstPartyMessage {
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
}

#[derive(Debug, Deserialize)]
pub(super) struct TargetMsg {
    pub name: String,
    #[serde(default)]
    pub kind: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ProfileMsg {
    #[serde(default)]
    pub test: bool,
}

pub(super) mod usage;

impl super::Session {
    /// Keep the unit names of outside dependencies too in a shared lane.
    /// Only first-party messages go on to the stale-build guard.
    pub(super) fn parse_message(&mut self, line: &[u8]) -> Option<FirstPartyMessage> {
        if self.usage.is_none()
            && !line.starts_with(br#"{"reason":"build-script-executed""#)
            && !line.windows(12).any(|w| w == b"path+file://")
        {
            return None;
        }
        let message = serde_json::from_slice(line).ok()?;
        let package_id = match &message {
            FirstPartyMessage::Artifact {
                package_id,
                target,
                filenames,
                fresh,
                ..
            } => {
                if let Some(usage) = &mut self.usage {
                    let outside = if is_first_party_id(package_id) {
                        &[][..]
                    } else {
                        filenames
                    };
                    usage.artifact(&self.build_dir, *fresh, &target.name, outside);
                }
                package_id
            }
            FirstPartyMessage::BuildScript {
                package_id,
                out_dir,
            } => {
                self.outputs.scripts.insert(out_dir.clone());
                if let Ok(path) = fastgate_base::path::canonical(out_dir) {
                    self.outputs.scripts.insert(path);
                }
                if let Some(usage) = &mut self.usage {
                    usage.output(&self.build_dir, out_dir, "");
                }
                package_id
            }
        };
        is_first_party_id(package_id).then_some(message)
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
    let mut parts = input.split('%');
    let mut out = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let byte = part
            .get(..2)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(byte.unwrap_or(b'%'));
        let rest = if byte.is_some() { &part[2..] } else { part };
        out.extend_from_slice(rest.as_bytes());
    }
    String::from_utf8_lossy(&out).into_owned()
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
            let prior = self.load_prior(&loc);
            if self.build_script_ran(&loc, prior.as_ref()) {
                self.ran_build_script_pkgs.insert(loc.package_root.clone());
                self.call_compiled.insert(loc.unit_key.clone(), loc);
            } else {
                self.check_fresh_unit(loc, prior.as_ref());
            }
        }
    }

    fn build_script_ran(&self, loc: &UnitLocation, prior: Option<&UnitRecord>) -> bool {
        let Some(invoked) = state::read_mtime(&loc.invoked_path) else {
            return false;
        };
        if self.emptied.contains(&loc.unit_key) {
            return self.rebuilt_after_emptying(loc, invoked);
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
    pub(crate) fn report(&self, project_root: &Path) -> Option<fastgate_diag::StaleBuildGuard> {
        if self.flagged_units.is_empty() && self.flagged_files.is_empty() {
            return None;
        }
        let files: BTreeSet<String> = self
            .flagged_files
            .iter()
            .map(|entry| {
                let path = Path::new(entry);
                path.strip_prefix(project_root)
                    .or_else(|_| path.strip_prefix(&self.workspace_root))
                    .map_or_else(|_| entry.clone(), |rel| rel.display().to_string())
            })
            .collect();
        let capped = |all: &BTreeSet<String>| all.iter().take(REPORT_LIMIT).cloned().collect();
        Some(fastgate_diag::StaleBuildGuard {
            files: capped(&files),
            total_files: files.len(),
            units: capped(&self.flagged_units),
            total_units: self.flagged_units.len(),
            retried: self.retried,
        })
    }
}

/// Resolves Cargo's `(target_dir, build_dir)` for a Rust build, respecting RAM placement,
/// the config's `target-dir`, and `build.build-dir` of `.cargo/config.toml`.
pub(crate) fn output_dirs(
    ctx: &fastgate_run::contract::RunCtx<'_>,
    settings: &fastgate_workspace::config::RustBuild,
    metadata: &crate::metadata::runner::Metadata,
) -> (PathBuf, PathBuf) {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    output_dirs_for(cwd, ctx.placement, settings, metadata)
}

/// Resolves Cargo's `(target_dir, build_dir)` from `cwd` and a resolved `placement`.
pub(crate) fn output_dirs_for(
    cwd: &Path,
    placement: Option<&fastgate_run::placement::Placement>,
    settings: &fastgate_workspace::config::RustBuild,
    metadata: &crate::metadata::runner::Metadata,
) -> (PathBuf, PathBuf) {
    let target_dir = match (placement, &settings.target_dir) {
        (Some(fastgate_run::placement::Placement::Ram(path)), _) => path.clone(),
        (_, Some(dir)) => cwd.join(dir),
        _ => metadata.target_directory.clone(),
    };
    let lane_build = match placement {
        Some(fastgate_run::placement::Placement::Lane(lane)) => {
            Some(crate::builds::lane::build_dir(&lane.dir))
        }
        _ => None,
    };
    let configured = metadata.build_directory.as_ref();
    let build_dir = lane_build
        .or_else(|| {
            configured
                .filter(|dir| **dir != metadata.target_directory)
                .cloned()
        })
        .unwrap_or_else(|| target_dir.clone());
    (target_dir, build_dir)
}

const MAX_RUSTC_INFO_BYTES: usize = 512 * 1024;

/// Cargo's `.rustc_info.json`: which file it is, and the `rustc -vV` answer it holds.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RustcInfoSnap {
    path: PathBuf,
    stat: fastgate_base::fs::inspect::Identity,
    pub version_stdout: Option<String>,
}

/// Reads Cargo's `.rustc_info.json` from `build_dir` (or `target_dir`) when present.
pub(super) fn read_rustc_info(build_dir: &Path, target_dir: &Path) -> Option<RustcInfoSnap> {
    let path = [build_dir, target_dir]
        .map(|dir| dir.join(".rustc_info.json"))
        .into_iter()
        .find(|path| path.is_file())?;
    let super::discover::PreCallEntry::File { stat, .. } = super::discover::probe_pre_call(&path)
    else {
        return None;
    };
    let bytes = fastgate_base::fs::regular::read(&path, MAX_RUSTC_INFO_BYTES).ok()??;
    Some(RustcInfoSnap {
        path,
        stat,
        version_stdout: parse_rustc_info_version(&bytes),
    })
}

fn parse_rustc_info_version(bytes: &[u8]) -> Option<String> {
    let info: Value = serde_json::from_slice(bytes).ok()?;
    let answered = |out: &Value| {
        let text = out.get("stdout")?.as_str()?;
        let is_version = out.get("success")?.as_bool()? && text.contains("commit-hash:");
        is_version.then(|| text.to_owned())
    };
    info.get("outputs")?
        .as_object()?
        .values()
        .find_map(answered)
}
