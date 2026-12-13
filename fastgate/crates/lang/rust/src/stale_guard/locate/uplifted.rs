//! Locates the Cargo unit directory for uplifted artifacts whose JSON path carries no unit hash
//! (for example `<target_dir>/<profile>/<bin>` or `<target_dir>/<profile>/examples/<ex>`).
//!
//! Never walks `target`: inspects only the single package's `<build_dir>/<profile>/build/<pkg>/`
//! folder (matching first by `(dev, ino)` hard-link identity and falling back to size, fingerprint
//! stem/features, and SHA-256 bytes when hard links were broken by a copy).

use super::{Named, TargetMsg, UnitLocation, legacy_dep_info, legacy_fingerprint, strip_base};
use crate::stale_guard::state::read_mtime;
use fastgate_base::fs::file;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

/// How Cargo built the unit, as its fingerprint names it.
pub(super) struct Built<'a> {
    pub stems: [String; 2],
    pub features: &'a [String],
}

pub(super) fn locate(
    named: &Named<'_>,
    (uplifted, target_dir): (&Path, &Path),
    package: &str,
    built: &Built<'_>,
) -> Result<UnitLocation, String> {
    let label = &named.label;
    let file_name = uplifted
        .file_name()
        .ok_or_else(|| format!("uplifted artifact has no filename for `{label}`"))?;
    let parent = uplifted
        .parent()
        .ok_or_else(|| format!("uplifted artifact has no parent for `{label}`"))?;
    let profile = match parent.parent() {
        Some(above) if parent.ends_with("examples") => above,
        _ => parent,
    };
    let profile = strip_base(target_dir, profile)
        .or_else(|| strip_base(named.build_dir, profile))
        .ok_or_else(|| {
            let uplifted = uplifted.display();
            format!("uplifted artifact {uplifted} is outside target dir for `{label}`")
        })?;
    let profile = named.build_dir.join(profile);
    let package_dir = profile.join("build").join(package);
    let meta = fs::symlink_metadata(uplifted)
        .map_err(|_| format!("could not stat uplifted artifact for `{label}`"))?;
    let id = file::id_with_metadata(uplifted, &meta).ok();
    let is_same = |path: &Path, meta: &Metadata| {
        id.is_some() && file::id_with_metadata(path, meta).ok() == id
    };

    if package_dir.is_dir() {
        let mut names = vec![file_name.to_owned()];
        names.extend(file_name.to_str().map(|name| name.replace('-', "_").into()));
        names.dedup();
        let mut same_size = Vec::new();
        let entries = fs::read_dir(&package_dir)
            .map_err(|_| format!("could not read package build dir for `{label}`"))?;
        for unit_dir in entries.flatten().map(|entry| entry.path()) {
            for (candidate, found) in candidates(&unit_dir.join("out"), &names) {
                if is_same(&candidate, &found) {
                    return named.modern(&unit_dir);
                }
                if found.len() == meta.len() && built.fits(&unit_dir.join("fingerprint")) {
                    same_size.push((unit_dir.clone(), candidate));
                }
            }
        }
        if same_size.len() > 1 {
            let equal = hash_file_bytes(uplifted).ok();
            same_size.retain(|(_, file)| equal.is_some() && hash_file_bytes(file).ok() == equal);
        }
        let units = same_size.iter().map(|(dir, _)| named.modern(dir));
        let mut units = units.collect::<Result<Vec<_>, _>>()?;
        units.sort_by_key(|unit| std::cmp::Reverse(read_mtime(&unit.invoked_path)));
        if !units.is_empty() {
            let mut newest = units.remove(0);
            newest.equal = units;
            return Ok(newest);
        }
    }

    // Before Cargo 1.100 the file is a hard link to one in `<profile>/deps/`.
    let deps = fs::read_dir(profile.join("deps"));
    for candidate in deps
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
    {
        if fs::symlink_metadata(&candidate).is_ok_and(|meta| is_same(&candidate, &meta))
            && let Some(fp_dir) = legacy_fingerprint(&profile, package, &candidate)
        {
            return named.legacy(&fp_dir, legacy_dep_info(&candidate));
        }
    }
    Err(format!(
        "could not locate Cargo unit directory for uplifted artifact `{label}`"
    ))
}

/// The files in a unit's `out` folder that the uplifted one may be: those with its name, else all
/// but the compiler's notes, because a `cdylib` example carries another name there.
fn candidates(out_dir: &Path, names: &[OsString]) -> Vec<(PathBuf, Metadata)> {
    let look = |path: PathBuf| Some((fs::symlink_metadata(&path).ok()?, path));
    let named = names.iter().filter_map(|name| look(out_dir.join(name)));
    let mut found: Vec<_> = named.collect();
    if found.is_empty() {
        let files = fs::read_dir(out_dir).into_iter().flatten().flatten();
        let is_note = |path: &PathBuf| {
            path.extension()
                .is_some_and(|ext| ext == "d" || ext == "rmeta")
        };
        let files = files
            .map(|entry| entry.path())
            .filter(|path| !is_note(path));
        found.extend(files.filter_map(look).filter(|(meta, _)| meta.is_file()));
    }
    found.into_iter().map(|(meta, path)| (path, meta)).collect()
}

/// The names a unit's fingerprint may have: with the target's name, and with `_` for each `-`.
pub(super) fn fingerprint_stems(target: &TargetMsg, test: bool) -> [String; 2] {
    let kind = match (target.kind.first().map_or("", String::as_str), test) {
        (kind @ ("bin" | "example" | "bench"), _) => kind,
        ("custom-build", false) => "build-script",
        ("test", true) => "integration-test",
        _ => "lib",
    };
    let test = if test { "test-" } else { "" };
    let name = &target.name;
    [name.clone(), name.replace('-', "_")].map(|name| format!("{test}{kind}-{name}"))
}

impl Built<'_> {
    /// Whether the fingerprint in `dir` is of this target with these features.
    fn fits(&self, dir: &Path) -> bool {
        let read = |stem| fs::read(dir.join(format!("{stem}.json"))).ok();
        let doc = self.stems.iter().find_map(read);
        let Some(Ok(doc)) = doc.map(|bytes| serde_json::from_slice::<Value>(&bytes)) else {
            return false;
        };
        let features = doc.get("features").and_then(Value::as_str);
        features.is_none_or(|features| features == format!("{:?}", self.features))
    }
}

pub(in crate::stale_guard) fn hash_file_bytes(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(hasher.finalize().into()),
            n => hasher.update(&buf[..n]),
        }
    }
}
