//! Deriving a Cargo unit's key, timestamp, fingerprint, and dep-info paths directly from Cargo's
//! JSON messages without walking `target`.
//!
//! On Cargo 1.100+'s `<build_dir>/<profile>/build/<pkg>/<hash>/out/<artifact>` layout, fresh
//! compile artifacts resolve their key and `invoked.timestamp` path with zero directory scans;
//! fingerprint hash files and `.d` paths are discovered lazily only when a unit is compiled,
//! untrusted, or needs a `.d` re-read.

pub(super) mod uplifted;

use super::messages::{FirstPartyMessage, package_root_from_id};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uplifted::{UpliftedTarget, locate_uplifted};

/// Everything the guard needs to inspect or invalidate one first-party Cargo unit.
#[derive(Debug, Clone)]
pub(super) struct UnitLocation {
    /// Unit directory path relative to `build_dir` (unique stable key per unit).
    pub unit_key: PathBuf,
    /// Absolute Cargo 1.100+ unit directory (`<build_dir>/<profile>/build/<pkg>/<hash>`), set when
    /// fingerprint/dep-info files may be resolved lazily.
    pub unit_dir: Option<PathBuf>,
    /// Absolute path to the Cargo fingerprint hash file to empty in order to force recompile.
    pub hash_file: Option<PathBuf>,
    /// Absolute path to the Cargo fingerprint JSON file (`<hash_file>.json`).
    pub fp_json: Option<PathBuf>,
    /// Absolute path to Cargo's `invoked.timestamp` for this unit.
    pub invoked_path: PathBuf,
    /// Absolute path to the unit's `.d` dep-info file (compile units only).
    pub dep_info: Option<PathBuf>,
    /// Canonical absolute package root directory.
    pub package_root: PathBuf,
    /// Short human-readable unit label, e.g. `mathlib (lib)` or `mathlib (build-script)`.
    pub label: String,
    /// Normalized Rust crate identifier (`-` replaced by `_`), used only as fallback for
    /// library/proc-macro targets whose own fingerprint hash file is empty/unreadable.
    pub crate_name: String,
    /// True only for units that another crate can depend on as a library/proc-macro/build-script
    /// (never for test harnesses, binaries, examples, or benches).
    pub can_be_dep: bool,
    pub is_build_script: bool,
    /// The other units that built a file with the same bytes, when Cargo made a copy of it for the
    /// message, so that nothing tells which unit it came from. This one was started last.
    pub equal: Vec<UnitLocation>,
}

impl UnitLocation {
    /// The folder of this unit's Cargo fingerprint. Without it Cargo must build the unit again.
    pub(super) fn fingerprint_dir(&self) -> Option<PathBuf> {
        let file = self.hash_file.as_deref().or(self.fp_json.as_deref());
        match (file, &self.unit_dir) {
            (Some(file), _) => file.parent().map(Path::to_path_buf),
            (None, Some(unit)) => Some(unit.join("fingerprint")),
            (None, None) => None,
        }
    }

    /// Populates `hash_file`, `fp_json`, and (for compile units) `dep_info` if they were deferred
    /// on the Cargo 1.100+ fast path.
    pub(super) fn ensure_resolved(&mut self) -> Result<(), String> {
        let Some(unit_dir) = &self.unit_dir else {
            return Ok(());
        };
        if self.hash_file.is_none() || self.fp_json.is_none() {
            let fp_dir = unit_dir.join("fingerprint");
            let prefix = self.is_build_script.then_some("run-build-script-");
            let fp_json = find_single_json(&fp_dir, prefix).ok_or_else(|| {
                format!(
                    "missing fingerprint json in {} for `{}`",
                    fp_dir.display(),
                    self.label
                )
            })?;
            let hash_file = fp_json.with_extension("");
            self.fp_json = Some(fp_json);
            self.hash_file = Some(hash_file);
        }
        if !self.is_build_script && self.dep_info.is_none() {
            let dep_info = find_single_dep_info(&unit_dir.join("out"))
                .ok_or_else(|| format!("missing dep-info (.d) file for `{}`", self.label))?;
            self.dep_info = Some(dep_info);
        }
        Ok(())
    }
}

/// Locates the Cargo unit's key, timestamp, and (lazily for modern compile units) fingerprint
/// files directly from `msg`. Never walks `target`.
pub(super) fn locate_unit(
    msg: &FirstPartyMessage,
    package_roots: &HashMap<String, PathBuf>,
    package_names: &HashMap<String, String>,
    target_dir: &Path,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    match msg {
        FirstPartyMessage::BuildScript {
            package_id,
            out_dir,
        } => locate_build_script(package_id, out_dir, package_roots, package_names, build_dir),
        FirstPartyMessage::Artifact {
            package_id,
            manifest_path,
            target_name,
            target_kind,
            profile_test,
            features,
            filenames,
            ..
        } => {
            let pkg_root = package_roots
                .get(package_id)
                .cloned()
                .or_else(|| {
                    manifest_path.parent().map(|p| {
                        fastgate_base::path::canonical(p).unwrap_or_else(|_| p.to_path_buf())
                    })
                })
                .ok_or_else(|| format!("missing package root for `{package_id}`"))?;
            let pkg_name = package_names
                .get(package_id)
                .cloned()
                .or_else(|| pkg_name_from_id(package_id, &pkg_root));
            let kind = target_kind.first().map(String::as_str).unwrap_or("unit");
            let label = if *profile_test {
                format!("{target_name} (test {kind})")
            } else {
                format!("{target_name} ({kind})")
            };
            let can_be_dep = !*profile_test
                && target_kind.iter().any(|k| {
                    matches!(
                        k.as_str(),
                        "lib"
                            | "rlib"
                            | "dylib"
                            | "cdylib"
                            | "staticlib"
                            | "proc-macro"
                            | "custom-build"
                    )
                });
            let mut loc = locate_artifact(
                filenames,
                &pkg_root,
                pkg_name.as_deref(),
                target_name,
                target_kind,
                *profile_test,
                features,
                &label,
                target_dir,
                build_dir,
            )?;
            loc.can_be_dep = can_be_dep;
            for unit in &mut loc.equal {
                unit.can_be_dep = can_be_dep;
            }
            Ok(loc)
        }
    }
}

fn locate_build_script(
    package_id: &str,
    out_dir: &Path,
    package_roots: &HashMap<String, PathBuf>,
    package_names: &HashMap<String, String>,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    let pkg_root = package_roots
        .get(package_id)
        .cloned()
        .or_else(|| package_root_from_id(package_id))
        .ok_or_else(|| format!("missing package root for build script `{package_id}`"))?;
    let pkg_name = package_names
        .get(package_id)
        .cloned()
        .or_else(|| pkg_name_from_id(package_id, &pkg_root))
        .unwrap_or_else(|| package_id.to_owned());
    let label = format!("{pkg_name} (build-script)");
    let unit_dir = out_dir
        .parent()
        .ok_or_else(|| format!("build-script out_dir has no parent for `{label}`"))?;

    // Cargo 1.100+ layout: `<build_dir>/<profile>/build/<pkg>/<hash>/fingerprint/` and `run/invoked.timestamp`.
    let modern_fp = unit_dir.join("fingerprint");
    if modern_fp.is_dir() {
        let fp_json = find_single_json(&modern_fp, Some("run-build-script-"))
            .ok_or_else(|| format!("missing build-script fingerprint json for `{label}`"))?;
        let hash_file = fp_json.with_extension("");
        let run_invoked = unit_dir.join("run").join("invoked.timestamp");
        let invoked_path = if run_invoked.exists() {
            run_invoked
        } else {
            modern_fp.join("invoked.timestamp")
        };
        let unit_key = relative_to_build(build_dir, unit_dir)?;
        return Ok(UnitLocation {
            unit_key,
            unit_dir: Some(unit_dir.to_path_buf()),
            hash_file: Some(hash_file),
            fp_json: Some(fp_json),
            invoked_path,
            dep_info: None,
            package_root: pkg_root,
            label,
            crate_name: "build_script_build".to_owned(),
            can_be_dep: true,
            is_build_script: true,
            equal: Vec::new(),
        });
    }

    // Legacy layout: `<profile>/build/<pkg>-<hash>/out` -> `<profile>/.fingerprint/<pkg>-<hash>/`.
    let folder_name = unit_dir
        .file_name()
        .ok_or_else(|| format!("missing unit folder name for `{label}`"))?;
    let profile_dir = unit_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| format!("missing profile dir for `{label}`"))?;
    let legacy_fp = profile_dir.join(".fingerprint").join(folder_name);
    let fp_json = find_single_json(&legacy_fp, Some("run-build-script-"))
        .ok_or_else(|| format!("missing legacy build-script fingerprint json for `{label}`"))?;
    let hash_file = fp_json.with_extension("");
    let unit_invoked = unit_dir.join("invoked.timestamp");
    let invoked_path = if unit_invoked.exists() {
        unit_invoked
    } else {
        legacy_fp.join("invoked.timestamp")
    };
    let unit_key = relative_to_build(build_dir, &legacy_fp)?;
    Ok(UnitLocation {
        unit_key,
        unit_dir: None,
        hash_file: Some(hash_file),
        fp_json: Some(fp_json),
        invoked_path,
        dep_info: None,
        package_root: pkg_root,
        label,
        crate_name: "build_script_build".to_owned(),
        can_be_dep: true,
        is_build_script: true,
        equal: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn locate_artifact(
    filenames: &[PathBuf],
    pkg_root: &Path,
    pkg_name: Option<&str>,
    target_name: &str,
    target_kind: &[String],
    profile_test: bool,
    features: &[String],
    label: &str,
    target_dir: &Path,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    // 1. Direct Cargo 1.100+ path: `<build_dir>/<profile>/build/<pkg>/<hash>/out/<artifact>`.
    for path in filenames {
        if let Some(out_dir) = path.parent()
            && out_dir.file_name().is_some_and(|n| n == "out")
            && let Some(unit_dir) = out_dir.parent()
            && let Ok(unit_key) = relative_to_build(build_dir, unit_dir)
        {
            return Ok(UnitLocation {
                unit_key,
                unit_dir: Some(unit_dir.to_path_buf()),
                hash_file: None,
                fp_json: None,
                invoked_path: unit_dir.join("fingerprint").join("invoked.timestamp"),
                dep_info: None,
                package_root: pkg_root.to_path_buf(),
                label: label.to_owned(),
                crate_name: target_name.replace('-', "_"),
                can_be_dep: false,
                is_build_script: false,
                equal: Vec::new(),
            });
        }
    }

    // 2. Direct legacy Cargo path: `<profile>/deps/<name>-<16hex>...` or
    //    `<profile>/build/<pkg>-<hash>/build-script-*`.
    for path in filenames {
        if let Some(deps_dir) = path.parent()
            && deps_dir.file_name().is_some_and(|n| n == "deps")
            && let Some(profile_dir) = deps_dir.parent()
            && let Some(hash) = extract_legacy_hash(path)
            && let Some(pkg) = pkg_name
        {
            let fp_dir = profile_dir
                .join(".fingerprint")
                .join(format!("{pkg}-{hash}"));
            if fp_dir.is_dir() {
                return unit_from_legacy_dir(
                    &fp_dir,
                    legacy_dep_info(path),
                    pkg_root,
                    target_name,
                    label,
                    build_dir,
                );
            }
        }
        if let Some(unit_dir) = path.parent()
            && let Some(build_parent) = unit_dir.parent()
            && build_parent.file_name().is_some_and(|n| n == "build")
            && let Some(profile_dir) = build_parent.parent()
            && let Some(folder_name) = unit_dir.file_name()
        {
            let fp_dir = profile_dir.join(".fingerprint").join(folder_name);
            if fp_dir.is_dir() {
                return unit_from_legacy_dir(
                    &fp_dir,
                    find_single_dep_info(unit_dir),
                    pkg_root,
                    target_name,
                    label,
                    build_dir,
                );
            }
        }
    }

    // 3. Uplifted path without a hash (e.g., `<target_dir>/<profile>/<bin>` or `examples/<ex>`).
    let uplifted = filenames
        .first()
        .ok_or_else(|| format!("artifact `{label}` reported no filenames"))?;
    let pkg = pkg_name.ok_or_else(|| format!("missing package name for uplifted `{label}`"))?;
    locate_uplifted(&UpliftedTarget {
        uplifted,
        pkg_name: pkg,
        pkg_root,
        target_name,
        target_kind,
        profile_test,
        features,
        label,
        target_dir,
        build_dir,
    })
}

pub(super) fn unit_from_modern_dir_fast(
    unit_dir: &Path,
    pkg_root: &Path,
    target_name: &str,
    label: &str,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    let unit_key = relative_to_build(build_dir, unit_dir)?;
    Ok(UnitLocation {
        unit_key,
        unit_dir: Some(unit_dir.to_path_buf()),
        hash_file: None,
        fp_json: None,
        invoked_path: unit_dir.join("fingerprint").join("invoked.timestamp"),
        dep_info: None,
        package_root: pkg_root.to_path_buf(),
        label: label.to_owned(),
        crate_name: target_name.replace('-', "_"),
        can_be_dep: false,
        is_build_script: false,
        equal: Vec::new(),
    })
}

pub(super) fn unit_from_legacy_dir(
    fp_dir: &Path,
    dep_info: Option<PathBuf>,
    pkg_root: &Path,
    target_name: &str,
    label: &str,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    let fp_json = find_single_json(fp_dir, None)
        .ok_or_else(|| format!("missing legacy fingerprint json for `{label}`"))?;
    let hash_file = fp_json.with_extension("");
    let invoked_path = fp_dir.join("invoked.timestamp");
    let dep_info =
        dep_info.ok_or_else(|| format!("missing legacy dep-info (.d) file for `{label}`"))?;
    let unit_key = relative_to_build(build_dir, fp_dir)?;
    Ok(UnitLocation {
        unit_key,
        unit_dir: None,
        hash_file: Some(hash_file),
        fp_json: Some(fp_json),
        invoked_path,
        dep_info: Some(dep_info),
        package_root: pkg_root.to_path_buf(),
        label: label.to_owned(),
        crate_name: target_name.replace('-', "_"),
        can_be_dep: false,
        is_build_script: false,
        equal: Vec::new(),
    })
}

fn find_single_json(dir: &Path, prefix: Option<&str>) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut found = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Some(prefix) = prefix
            && !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(path);
    }
    found
}

fn find_single_dep_info(out_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(out_dir).ok()?;
    let mut found = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("d") {
            if found.is_some() {
                return None;
            }
            found = Some(path);
        }
    }
    found
}

pub(super) fn legacy_dep_info(artifact_path: &Path) -> Option<PathBuf> {
    let direct = artifact_path.with_extension("d");
    if direct.is_file() {
        return Some(direct);
    }
    let stem = artifact_path.file_stem()?.to_str()?;
    let without_lib = stem.strip_prefix("lib")?;
    let stripped = artifact_path.with_file_name(format!("{without_lib}.d"));
    stripped.is_file().then_some(stripped)
}

pub(super) fn extract_legacy_hash(path: &Path) -> Option<&str> {
    let stem = path.file_stem()?.to_str()?;
    let (_, tail) = stem.rsplit_once('-')?;
    (tail.len() == 16 && tail.bytes().all(|b| b.is_ascii_hexdigit())).then_some(tail)
}

fn relative_to_build(build_dir: &Path, path: &Path) -> Result<PathBuf, String> {
    strip_base(build_dir, path).ok_or_else(|| {
        format!(
            "unit path {} is outside build dir {}",
            path.display(),
            build_dir.display()
        )
    })
}

pub(super) fn strip_base(base: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let c_base = fastgate_base::path::canonical(base).ok()?;
    let c_path = fastgate_base::path::canonical(path).ok()?;
    c_path.strip_prefix(&c_base).ok().map(Path::to_path_buf)
}

fn pkg_name_from_id(package_id: &str, pkg_root: &Path) -> Option<String> {
    if let Some((_, after)) = package_id.rsplit_once('#') {
        if let Some((name, _)) = after.split_once('@') {
            return Some(name.to_owned());
        }
    } else if let Some((name, _)) = package_id.split_once(' ') {
        return Some(name.to_owned());
    }
    pkg_root
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
}
