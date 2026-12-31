//! A compile unit owns one fingerprint and its outputs. Build scripts can put
//! anything into their output folder, so leave those and split layouts alone.

use super::super::{days, regular, versions};
use fastgate_base::fs::file;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Deserialize)]
struct Fingerprint {
    target: u64,
    profile: u64,
    path: u64,
    rustc: u64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Group {
    package: PathBuf,
    kind_and_name: String,
    target: u64,
    profile: u64,
    source: u64,
}

pub(super) struct Unit {
    pub path: PathBuf,
    pub written: SystemTime,
    pub bytes: u64,
    pub linked: bool,
    pub compiler: u64,
}

#[derive(Default)]
pub(super) struct Members(BTreeMap<PathBuf, Option<String>>);

pub(super) fn read(
    workspace: &Path,
    build: &Path,
    path: PathBuf,
    members: &mut Members,
) -> Option<(Group, Unit)> {
    if !days::unit_key(path.strip_prefix(build).ok()?) {
        return None;
    }
    let package = path.parent()?;
    let files = Files::read(build, &path)?;
    let (kind_and_name, fp) = files.fingerprint()?;
    let hash = path.file_name()?.to_str()?;
    if !files.own(workspace, package.file_name()?.to_str()?, hash, members) {
        return None;
    }
    let group = Group {
        package: package.to_owned(),
        kind_and_name,
        target: fp.target,
        profile: fp.profile,
        source: fp.path,
    };
    let unit = Unit {
        path,
        written: files.written?,
        bytes: files.bytes,
        linked: files.linked,
        compiler: fp.rustc,
    };
    Some((group, unit))
}

impl Files {
    fn read(build: &Path, path: &Path) -> Option<Self> {
        let mut files = Self::default();
        for entry in fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name();
            if !matches!(name.to_str()?, "fingerprint" | "out")
                || !entry.file_type().ok()?.is_dir()
                || !super::same_disk(build, &entry.path())
            {
                return None;
            }
            files.list(&entry.path(), name == "out")?;
        }
        Some(files)
    }
}

#[derive(Default)]
struct Files {
    fingerprint: Vec<String>,
    outputs: Vec<String>,
    json: Option<PathBuf>,
    dep: Option<PathBuf>,
    written: Option<SystemTime>,
    bytes: u64,
    linked: bool,
}

impl Files {
    fn list(&mut self, dir: &Path, out: bool) -> Option<()> {
        let disk = versions::device(&dir.symlink_metadata().ok()?);
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || versions::device(&meta) != disk {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            // Metadata and split debug info share their bytes with incremental storage. Removing
            // the unit frees no bytes for that name, and never touches the other one.
            if file::has_other_names(&meta) {
                self.linked |= !out || !(name.ends_with(".rmeta") || split_debug_info(&name));
            } else {
                self.bytes += meta.len();
            }
            if out {
                if name.ends_with(".d") && self.dep.replace(entry.path()).is_some() {
                    return None;
                }
                self.outputs.push(name);
            } else {
                if name == "invoked.timestamp" {
                    self.written = Some(meta.modified().ok()?);
                }
                if name.ends_with(".json") && self.json.replace(entry.path()).is_some() {
                    return None;
                }
                self.fingerprint.push(name);
            }
        }
        Some(())
    }

    fn fingerprint(&self) -> Option<(String, Fingerprint)> {
        let path = self.json.as_ref()?;
        let stem = path.file_stem()?.to_str()?;
        let prefixes = ["lib-", "bin-", "example-", "bench-", "test-"];
        let allowed = [
            stem.to_owned(),
            format!("dep-{stem}"),
            format!("output-{stem}"),
            format!("{stem}.json"),
            "invoked.timestamp".to_owned(),
        ];
        if !prefixes.iter().any(|prefix| stem.starts_with(prefix))
            || !self.fingerprint.contains(&allowed[0])
            || !self.fingerprint.contains(&allowed[1])
            || !self.fingerprint.iter().all(|name| allowed.contains(name))
        {
            return None;
        }
        let data = regular::read(path, 1 << 20).ok()??;
        Some((stem.to_owned(), serde_json::from_slice(&data).ok()?))
    }

    fn own(&self, workspace: &Path, package: &str, hash: &str, members: &mut Members) -> bool {
        let Some(dep) = &self.dep else { return false };
        let Some(stem) = dep.file_stem().and_then(|stem| stem.to_str()) else {
            return false;
        };
        let output = |name: &String| {
            let name = name
                .strip_prefix("lib")
                .filter(|s| s.starts_with(stem))
                .unwrap_or(name);
            name.strip_prefix(stem).is_some_and(|end| {
                matches!(
                    end,
                    "" | ".d" | ".rlib" | ".rmeta" | ".so" | ".dylib" | ".a"
                ) || (end.starts_with('.') && split_debug_info(end))
            })
        };
        stem.ends_with(&format!("-{hash}"))
            && self.outputs.len() > 1
            && self.outputs.iter().all(output)
            && members.name(workspace, dep) == Some(package)
    }
}

/// Whether rustc left this file beside a crate for its debug info, which a debugger reads from
/// there when the profile keeps it split. macOS does so unless the profile says otherwise.
fn split_debug_info(name: &str) -> bool {
    name.ends_with(".rcgu.o") || name.ends_with(".rcgu.dwo")
}

impl Members {
    /// rustc starts the dependency list with the crate root. For a workspace
    /// member Cargo passes a relative path. Registry and git sources are absolute.
    fn name(&mut self, workspace: &Path, dep: &Path) -> Option<&str> {
        use std::io::{BufRead, BufReader, Read};
        let file = regular::open(dep).ok()??;
        let mut line = String::new();
        BufReader::new(file.take(16384)).read_line(&mut line).ok()?;
        let inputs = line.strip_prefix(dep.to_str()?)?.strip_prefix(": ")?;
        let source = Path::new(inputs.split_whitespace().next()?);
        if !source
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return None;
        }
        let source = workspace.join(source);
        self.0
            .entry(source.clone())
            .or_insert_with(|| member(workspace, &source))
            .as_deref()
    }
}

fn member(workspace: &Path, source: &Path) -> Option<String> {
    if source.canonicalize().ok()? != source || !source.is_file() {
        return None;
    }
    let root = source
        .parent()?
        .ancestors()
        .take_while(|p| p.starts_with(workspace))
        .find(|p| p.join("Cargo.toml").is_file())?;
    let bytes = regular::read(&root.join("Cargo.toml"), 1 << 20).ok()??;
    let doc: toml::Value = toml::from_str(std::str::from_utf8(&bytes).ok()?).ok()?;
    if root != workspace && crate::builds::workspace::root_of(root, "Cargo.toml").ok()? != workspace
    {
        return None;
    }
    Some(doc.get("package")?.get("name")?.as_str()?.to_owned())
}
