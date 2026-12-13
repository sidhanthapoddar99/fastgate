//! Locates the Cargo unit directory for uplifted artifacts whose JSON path carries no unit hash
//! (for example `<target_dir>/<profile>/<bin>` or `<target_dir>/<profile>/examples/<ex>`).
//!
//! Never walks `target`: inspects only the single package's `<build_dir>/<profile>/build/<pkg>/`
//! folder (matching first by `(dev, ino)` hard-link identity and falling back to size, fingerprint
//! stem/features, and SHA-256 bytes when hard links were broken by a copy).

use super::{
    UnitLocation, extract_legacy_hash, legacy_dep_info, strip_base, unit_from_legacy_dir,
    unit_from_modern_dir_fast,
};
use fastgate_base::fs::file;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) struct UpliftedTarget<'a> {
    pub uplifted: &'a Path,
    pub pkg_name: &'a str,
    pub pkg_root: &'a Path,
    pub target_name: &'a str,
    pub target_kind: &'a [String],
    pub profile_test: bool,
    pub features: &'a [String],
    pub label: &'a str,
    pub target_dir: &'a Path,
    pub build_dir: &'a Path,
}

pub(super) fn locate_uplifted(req: &UpliftedTarget<'_>) -> Result<UnitLocation, String> {
    let file_name = req
        .uplifted
        .file_name()
        .ok_or_else(|| format!("uplifted artifact has no filename for `{}`", req.label))?;
    let parent = req
        .uplifted
        .parent()
        .ok_or_else(|| format!("uplifted artifact has no parent for `{}`", req.label))?;
    let profile_dir_in_target = if parent.file_name().is_some_and(|n| n == "examples") {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    };
    let profile_rel = strip_base(req.target_dir, profile_dir_in_target)
        .or_else(|| strip_base(req.build_dir, profile_dir_in_target))
        .ok_or_else(|| {
            format!(
                "uplifted artifact {} is outside target dir for `{}`",
                req.uplifted.display(),
                req.label
            )
        })?;
    let profile_build = req.build_dir.join(&profile_rel);
    let pkg_build_dir = profile_build.join("build").join(req.pkg_name);

    let uplifted_meta = fs::symlink_metadata(req.uplifted)
        .map_err(|_| format!("could not stat uplifted artifact for `{}`", req.label))?;
    let uplifted_id = file::id_with_metadata(req.uplifted, &uplifted_meta).ok();
    let uplifted_size = uplifted_meta.len();

    if pkg_build_dir.is_dir() {
        let mut size_matches = Vec::new();
        let stems = expected_fp_stems(req.target_kind, req.target_name, req.profile_test);
        let alt_name = file_name
            .to_str()
            .filter(|s| s.contains('-'))
            .map(|s| s.replace('-', "_"));
        let entries = fs::read_dir(&pkg_build_dir)
            .map_err(|_| format!("could not read package build dir for `{}`", req.label))?;
        for entry in entries.flatten() {
            let unit_dir = entry.path();
            if !unit_dir.is_dir() {
                continue;
            }
            let out_dir = unit_dir.join("out");
            let fp_dir = unit_dir.join("fingerprint");
            if let Some(matched) = match_in_out_dir(
                &out_dir,
                &fp_dir,
                file_name,
                alt_name.as_deref(),
                uplifted_id,
                uplifted_size,
                &stems,
                req.features,
                &mut size_matches,
                &unit_dir,
            ) {
                return unit_from_modern_dir_fast(
                    &matched,
                    req.pkg_root,
                    req.target_name,
                    req.label,
                    req.build_dir,
                );
            }
        }
        if size_matches.len() == 1 {
            return unit_from_modern_dir_fast(
                &size_matches[0].0,
                req.pkg_root,
                req.target_name,
                req.label,
                req.build_dir,
            );
        }
        if size_matches.len() > 1
            && let Ok(uplifted_hash) = hash_file_bytes(req.uplifted)
        {
            let mut exact: Vec<PathBuf> = size_matches
                .into_iter()
                .filter(|(_, cand)| hash_file_bytes(cand).ok().as_ref() == Some(&uplifted_hash))
                .map(|(dir, _)| dir)
                .collect();
            if exact.len() == 1 {
                return unit_from_modern_dir_fast(
                    &exact.remove(0),
                    req.pkg_root,
                    req.target_name,
                    req.label,
                    req.build_dir,
                );
            }
        }
    }

    // Legacy fallback: `<profile>/deps/` hard-link to uplifted file.
    let deps_dir = profile_build.join("deps");
    if let Some(u_id) = uplifted_id
        && deps_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&deps_dir)
    {
        for entry in entries.flatten() {
            let candidate = entry.path();
            let Ok(meta) = fs::symlink_metadata(&candidate) else {
                continue;
            };
            if file::id_with_metadata(&candidate, &meta).ok() == Some(u_id)
                && let Some(hash) = extract_legacy_hash(&candidate)
            {
                let fp_dir = profile_build
                    .join(".fingerprint")
                    .join(format!("{}-{hash}", req.pkg_name));
                if fp_dir.is_dir() {
                    return unit_from_legacy_dir(
                        &fp_dir,
                        legacy_dep_info(&candidate),
                        req.pkg_root,
                        req.target_name,
                        req.label,
                        req.build_dir,
                    );
                }
            }
        }
    }

    Err(format!(
        "could not locate Cargo unit directory for uplifted artifact `{}`",
        req.label
    ))
}

#[allow(clippy::too_many_arguments)]
fn match_in_out_dir(
    out_dir: &Path,
    fp_dir: &Path,
    file_name: &std::ffi::OsStr,
    alt_name: Option<&str>,
    uplifted_id: Option<file::FileId>,
    uplifted_size: u64,
    stems: &[String],
    features: &[String],
    size_matches: &mut Vec<(PathBuf, PathBuf)>,
    unit_dir: &Path,
) -> Option<PathBuf> {
    let mut tried_fast = false;
    for cand_name in std::iter::once(file_name).chain(alt_name.map(std::ffi::OsStr::new)) {
        let candidate = out_dir.join(cand_name);
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        tried_fast = true;
        if let (Some(u_id), Ok(c_id)) = (uplifted_id, file::id_with_metadata(&candidate, &meta))
            && u_id == c_id
        {
            return Some(unit_dir.to_path_buf());
        }
        if meta.len() == uplifted_size && fp_matches(fp_dir, stems, features) {
            size_matches.push((unit_dir.to_path_buf(), candidate));
        }
    }
    if tried_fast {
        return None;
    }
    // Fallback for cdylib/dylib/staticlib examples or hashed names inside `out/`: at most a
    // handful of files per unit.
    let Ok(entries) = fs::read_dir(out_dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let candidate = entry.path();
        if candidate
            .extension()
            .is_some_and(|ext| ext == "d" || ext == "rmeta")
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if let (Some(u_id), Ok(c_id)) = (uplifted_id, file::id_with_metadata(&candidate, &meta))
            && u_id == c_id
        {
            return Some(unit_dir.to_path_buf());
        }
        if meta.len() == uplifted_size && fp_matches(fp_dir, stems, features) {
            size_matches.push((unit_dir.to_path_buf(), candidate));
        }
    }
    None
}

fn expected_fp_stems(target_kind: &[String], target_name: &str, profile_test: bool) -> Vec<String> {
    let mut out = vec![expected_fp_stem(target_kind, target_name, profile_test)];
    if target_name.contains('-') {
        let under = target_name.replace('-', "_");
        let alt = expected_fp_stem(target_kind, &under, profile_test);
        if !out.contains(&alt) {
            out.push(alt);
        }
    }
    out
}

fn expected_fp_stem(target_kind: &[String], target_name: &str, profile_test: bool) -> String {
    let kind = target_kind.first().map(String::as_str).unwrap_or("");
    if profile_test {
        match kind {
            "bin" => format!("test-bin-{target_name}"),
            "test" => format!("test-integration-test-{target_name}"),
            "example" => format!("test-example-{target_name}"),
            "bench" => format!("test-bench-{target_name}"),
            _ => format!("test-lib-{target_name}"),
        }
    } else {
        match kind {
            "bin" => format!("bin-{target_name}"),
            "example" => format!("example-{target_name}"),
            "bench" => format!("bench-{target_name}"),
            "custom-build" => format!("build-script-{target_name}"),
            _ => format!("lib-{target_name}"),
        }
    }
}

fn fp_matches(fp_dir: &Path, stems: &[String], features: &[String]) -> bool {
    let bytes = stems
        .iter()
        .find_map(|stem| fs::read(fp_dir.join(format!("{stem}.json"))).ok());
    let Some(bytes) = bytes else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(raw) = doc.get("features").and_then(Value::as_str) else {
        return true;
    };
    let expected = format!("{features:?}");
    raw == expected
}

pub(in crate::stale_guard) fn hash_file_bytes(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}
