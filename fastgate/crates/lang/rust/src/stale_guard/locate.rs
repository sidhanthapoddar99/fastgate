//! Deriving a Cargo unit's key, timestamp, fingerprint, and dep-info paths directly from Cargo's
//! JSON messages without walking `target`.
//!
//! On Cargo 1.100+'s `<build_dir>/<profile>/build/<pkg>/<hash>/out/<artifact>` layout, fresh
//! compile artifacts resolve their key and `invoked.timestamp` path with zero directory scans;
//! fingerprint hash files and `.d` paths are discovered lazily only when a unit is compiled,
//! untrusted, or needs a `.d` re-read.

pub(super) mod uplifted;

use super::messages::{FirstPartyMessage, TargetMsg, package_root_from_id};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// What a unit is to the units that depend on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    /// One run of a package's build script.
    ScriptRun,
    /// The build script's own program.
    Script,
    /// A library or a proc-macro, with the name of its package and the one that other crates use
    /// for it, unless they rename the package.
    Library { package: String, name: String },
    /// A test, a binary, an example or a benchmark.
    Other,
}

/// Everything the guard needs to inspect or invalidate one first-party Cargo unit.
#[derive(Debug, Clone)]
pub(super) struct UnitLocation {
    /// Unit directory path relative to `build_dir` (unique stable key per unit).
    pub unit_key: PathBuf,
    /// Absolute Cargo 1.100+ unit directory (`<build_dir>/<profile>/build/<pkg>/<hash>`), set when
    /// fingerprint/dep-info files may be resolved lazily.
    pub unit_dir: Option<PathBuf>,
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
    pub kind: Kind,
    /// The other units that built a file with the same bytes, when Cargo made a copy of it for the
    /// message, so that nothing tells which unit it came from. This one was started last.
    pub equal: Vec<UnitLocation>,
}

impl UnitLocation {
    /// The Cargo fingerprint hash file to empty in order to force a recompile.
    pub(super) fn hash_file(&self) -> Option<PathBuf> {
        Some(self.fp_json.as_ref()?.with_extension(""))
    }

    /// Whether Cargo finished this unit and nothing has emptied its fingerprint since.
    pub(super) fn is_built(&self) -> bool {
        self.hash_file().is_some_and(|file| {
            fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        })
    }

    /// The folder of this unit's Cargo fingerprint. Without it Cargo must build the unit again.
    pub(super) fn fingerprint_dir(&self) -> Option<PathBuf> {
        match &self.fp_json {
            Some(file) => file.parent().map(Path::to_path_buf),
            None => Some(self.unit_dir.as_ref()?.join("fingerprint")),
        }
    }

    /// Populates `fp_json` and (for compile units) `dep_info` if they were deferred on the Cargo
    /// 1.100+ fast path.
    pub(super) fn ensure_resolved(&mut self) -> Result<(), String> {
        let Some(unit_dir) = &self.unit_dir else {
            return Ok(());
        };
        let script_run = self.kind == Kind::ScriptRun;
        if self.fp_json.is_none() {
            let folder = unit_dir.join("fingerprint");
            let found = fingerprint_json(&folder, script_run).ok_or_else(|| {
                let folder = folder.display();
                format!("missing fingerprint json in {folder} for `{}`", self.label)
            })?;
            self.fp_json = Some(found);
        }
        if !script_run && self.dep_info.is_none() {
            let found = only_file(&unit_dir.join("out"), "d", "")
                .ok_or_else(|| format!("missing dep-info (.d) file for `{}`", self.label))?;
            self.dep_info = Some(found);
        }
        Ok(())
    }
}

/// What Cargo's message says of a unit, wherever its files are.
struct Named<'a> {
    build_dir: &'a Path,
    package_root: PathBuf,
    label: String,
    kind: Kind,
}

impl Named<'_> {
    /// The unit that keeps its files in `folder`, with none of them looked for yet.
    fn unit(&self, folder: &Path, invoked_path: PathBuf) -> Result<UnitLocation, String> {
        let unit_key = strip_base(self.build_dir, folder).ok_or_else(|| {
            let (folder, build) = (folder.display(), self.build_dir.display());
            format!("unit path {folder} is outside build dir {build}")
        })?;
        Ok(UnitLocation {
            unit_key,
            unit_dir: None,
            fp_json: None,
            invoked_path,
            dep_info: None,
            package_root: self.package_root.clone(),
            label: self.label.clone(),
            kind: self.kind.clone(),
            equal: Vec::new(),
        })
    }

    /// A unit of Cargo 1.100+, which keeps everything in one folder.
    fn modern(&self, unit_dir: &Path) -> Result<UnitLocation, String> {
        let mut unit = self.unit(unit_dir, unit_dir.join("fingerprint/invoked.timestamp"))?;
        unit.unit_dir = Some(unit_dir.to_path_buf());
        Ok(unit)
    }

    /// A unit of an older Cargo, whose fingerprint is in `fp_dir`.
    fn legacy(&self, fp_dir: &Path, dep_info: Option<PathBuf>) -> Result<UnitLocation, String> {
        let missing = |what: &str| format!("missing legacy {what} for `{}`", self.label);
        let fp_json = fingerprint_json(fp_dir, false).ok_or_else(|| missing("fingerprint json"))?;
        let dep_info = dep_info.ok_or_else(|| missing("dep-info (.d) file"))?;
        Ok(UnitLocation {
            fp_json: Some(fp_json),
            dep_info: Some(dep_info),
            ..self.unit(fp_dir, fp_dir.join("invoked.timestamp"))?
        })
    }
}

/// Locates the Cargo unit's key, timestamp, and (lazily for modern compile units) fingerprint
/// files directly from `msg`. Never walks `target`. `packages` holds each known package's folder
/// and name by its ID.
pub(super) fn locate_unit(
    msg: &FirstPartyMessage,
    packages: &HashMap<String, (PathBuf, String)>,
    target_dir: &Path,
    build_dir: &Path,
) -> Result<UnitLocation, String> {
    let (FirstPartyMessage::Artifact { package_id, .. }
    | FirstPartyMessage::BuildScript { package_id, .. }) = msg;
    let known = packages.get(package_id);
    let root = known
        .map(|(root, _)| root.clone())
        .or_else(|| match msg {
            FirstPartyMessage::Artifact { manifest_path, .. } => {
                let folder = manifest_path.parent()?;
                Some(fastgate_base::path::canonical(folder).unwrap_or_else(|_| folder.into()))
            }
            FirstPartyMessage::BuildScript { .. } => package_root_from_id(package_id),
        })
        .ok_or_else(|| format!("missing package root for `{package_id}`"))?;
    let name = known
        .map(|(_, name)| name.clone())
        .or_else(|| pkg_name_from_id(package_id, &root));
    let named = |label, kind| Named {
        build_dir,
        package_root: root,
        label,
        kind,
    };
    match msg {
        FirstPartyMessage::BuildScript { out_dir, .. } => {
            let name = name.as_ref().unwrap_or(package_id);
            let label = format!("{name} (build-script)");
            locate_script_run(&named(label, Kind::ScriptRun), out_dir)
        }
        FirstPartyMessage::Artifact {
            target,
            profile,
            features,
            filenames,
            ..
        } => {
            let shown = target.kind.first().map_or("unit", String::as_str);
            let test = if profile.test { "test " } else { "" };
            let label = format!("{} ({test}{shown})", target.name);
            let named = named(label, artifact_kind(target, profile.test, name.as_deref()));
            if let Some(found) = locate_artifact(&named, name.as_deref(), filenames) {
                return found;
            }
            // An uplifted path without a hash, as `<target_dir>/<profile>/<bin>`.
            let label = &named.label;
            let uplifted = filenames
                .first()
                .ok_or_else(|| format!("artifact `{label}` reported no filenames"))?;
            let package =
                name.ok_or_else(|| format!("missing package name for uplifted `{label}`"))?;
            let built = uplifted::Built {
                stems: uplifted::fingerprint_stems(target, profile.test),
                features,
            };
            uplifted::locate(&named, (uplifted, target_dir), &package, &built)
        }
    }
}

fn artifact_kind(target: &TargetMsg, test: bool, package: Option<&str>) -> Kind {
    const LIBRARIES: [&str; 6] = ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];
    let is = |kinds: &[&str]| {
        target
            .kind
            .iter()
            .any(|kind| kinds.contains(&kind.as_str()))
    };
    if !test && is(&["custom-build"]) {
        Kind::Script
    } else if !test && is(&LIBRARIES) {
        Kind::Library {
            package: package.unwrap_or_default().to_owned(),
            name: target.name.replace('-', "_"),
        }
    } else {
        Kind::Other
    }
}

fn locate_script_run(named: &Named<'_>, out_dir: &Path) -> Result<UnitLocation, String> {
    let label = &named.label;
    let unit_dir = out_dir
        .parent()
        .ok_or_else(|| format!("build-script out_dir has no parent for `{label}`"))?;
    // Cargo 1.100+: `<build_dir>/<profile>/build/<pkg>/<hash>/{fingerprint,run}/`.
    let modern = unit_dir.join("fingerprint");
    let is_modern = modern.is_dir();
    let (fp_dir, run) = if is_modern {
        (modern, unit_dir.join("run"))
    } else {
        // Before: `<profile>/build/<pkg>-<hash>/out` and `<profile>/.fingerprint/<pkg>-<hash>/`.
        let folder = unit_dir
            .file_name()
            .ok_or_else(|| format!("missing unit folder name for `{label}`"))?;
        let profile = unit_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| format!("missing profile dir for `{label}`"))?;
        let fingerprint = profile.join(".fingerprint").join(folder);
        (fingerprint, unit_dir.to_path_buf())
    };
    let fp_json = fingerprint_json(&fp_dir, true).ok_or_else(|| {
        let legacy = if is_modern { "" } else { "legacy " };
        format!("missing {legacy}build-script fingerprint json for `{label}`")
    })?;
    let invoked = [run, fp_dir.clone()].map(|dir| dir.join("invoked.timestamp"));
    let [invoked, or_else] = invoked;
    let invoked = if invoked.exists() { invoked } else { or_else };
    let mut unit = named.unit(if is_modern { unit_dir } else { &fp_dir }, invoked)?;
    unit.unit_dir = is_modern.then(|| unit_dir.to_path_buf());
    unit.fp_json = Some(fp_json);
    Ok(unit)
}

/// The unit that a path with the unit's hash names, if one of `filenames` is such a path.
fn locate_artifact(
    named: &Named<'_>,
    package: Option<&str>,
    filenames: &[PathBuf],
) -> Option<Result<UnitLocation, String>> {
    // Cargo 1.100+: `<build_dir>/<profile>/build/<pkg>/<hash>/out/<artifact>`.
    let folders = || {
        filenames
            .iter()
            .filter_map(|path| Some((path, path.parent()?)))
    };
    for (_, folder) in folders() {
        if folder.file_name().is_some_and(|name| name == "out")
            && let Some(unit_dir) = folder.parent()
            && let Ok(unit) = named.modern(unit_dir)
        {
            return Some(Ok(unit));
        }
    }
    // Before: `<profile>/deps/<name>-<16hex>...` or `<profile>/build/<pkg>-<hash>/build-script-*`.
    for (path, folder) in folders() {
        let Some(above) = folder.parent() else {
            continue;
        };
        if folder.file_name().is_some_and(|name| name == "deps")
            && let Some(package) = package
            && let Some(fp_dir) = legacy_fingerprint(above, package, path)
        {
            return Some(named.legacy(&fp_dir, legacy_dep_info(path)));
        }
        if above.file_name().is_some_and(|name| name == "build")
            && let (Some(profile), Some(name)) = (above.parent(), folder.file_name())
        {
            let fp_dir = profile.join(".fingerprint").join(name);
            if fp_dir.is_dir() {
                return Some(named.legacy(&fp_dir, only_file(folder, "d", "")));
            }
        }
    }
    None
}

/// The fingerprint folder of the unit whose hash the file `artifact` carries in its name.
fn legacy_fingerprint(profile: &Path, package: &str, artifact: &Path) -> Option<PathBuf> {
    let (_, hash) = artifact.file_stem()?.to_str()?.rsplit_once('-')?;
    let is_hash = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let folder = format!("{package}-{hash}");
    let found = profile.join(".fingerprint").join(folder);
    (is_hash && found.is_dir()).then_some(found)
}

fn legacy_dep_info(artifact: &Path) -> Option<PathBuf> {
    let direct = artifact.with_extension("d");
    if direct.is_file() {
        return Some(direct);
    }
    let without_lib = artifact.file_stem()?.to_str()?.strip_prefix("lib")?;
    let stripped = artifact.with_file_name(format!("{without_lib}.d"));
    stripped.is_file().then_some(stripped)
}

fn fingerprint_json(dir: &Path, script_run: bool) -> Option<PathBuf> {
    let prefix = if script_run { "run-build-script-" } else { "" };
    only_file(dir, "json", prefix)
}

/// The one file in `dir` with this extension and this start of its name. Two are an answer for
/// neither.
fn only_file(dir: &Path, extension: &str, prefix: &str) -> Option<PathBuf> {
    let mut found = fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path());
    let mut found = found.by_ref().filter(|path| {
        let name = path.file_name().unwrap_or_default().as_encoded_bytes();
        path.extension().is_some_and(|ext| ext == extension) && name.starts_with(prefix.as_bytes())
    });
    let first = found.next();
    first.filter(|_| found.next().is_none())
}

fn strip_base(base: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let c_base = fastgate_base::path::canonical(base).ok()?;
    let c_path = fastgate_base::path::canonical(path).ok()?;
    c_path.strip_prefix(&c_base).ok().map(Path::to_path_buf)
}

fn pkg_name_from_id(package_id: &str, pkg_root: &Path) -> Option<String> {
    let named = match package_id.rsplit_once('#') {
        Some((_, after)) => after.split_once('@'),
        None => package_id.split_once(' '),
    };
    let folder = || pkg_root.file_name()?.to_str();
    named
        .map(|(name, _)| name)
        .or_else(folder)
        .map(str::to_owned)
}
