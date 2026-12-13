//! Stamps what a Rust target's build read beyond the target's declared inventory: files, watched
//! folders and the links on the way to them.
//!
//! A pass answers for what the build read. So a stamp holds what the build recorded, and where
//! only the disk can give it, the disk must still hold what was recorded. Anything else stores
//! nothing.

use crate::contract::{CompiledDigest, CompiledInputs};
use fastgate_base::fs::file::is_absent;
use fastgate_cache::input::{
    InputKind, InputStamp, ResolvedCompiled, WatchedEntry, resolve_compiled_links,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The stamps to store beside the inventory's own, or why this pass cannot be stored.
///
/// Files inside the checkout become relative paths on save; files outside stay absolute and bind
/// the pass to this checkout.
pub(super) fn extra_compiled_stamps(
    compiled: &CompiledInputs,
    root: &Path,
    after: &fastgate_cache::declared::RunInputs,
    launched: &BTreeMap<String, String>,
) -> Result<Vec<InputStamp>, String> {
    stamp_all(compiled, root, after, launched)
        .map_err(|why| format!("{why}, so the pass was not stored"))
}

fn stamp_all(
    compiled: &CompiledInputs,
    root: &Path,
    after: &fastgate_cache::declared::RunInputs,
    launched: &BTreeMap<String, String>,
) -> Result<Vec<InputStamp>, String> {
    if let Some(why) = &compiled.refusal {
        return Err(why.clone());
    }
    let mut names = compiled.env_vars.iter();
    if let Some(name) = names.find(|name| super::key::env_is_unkeyed(name, true)) {
        return Err(format!(
            "the build reads `{name}`, which the pass key leaves out"
        ));
    }
    let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    let mut stamps = Stamps {
        output_dirs: with_canonical(compiled.output_dirs.iter().cloned()),
        external_dirs: registry_and_toolchain_dirs(&root, after.stamps(), launched),
        inventory: inventory_files(&root, after.stamps()),
        root: &root,
        files: BTreeMap::new(),
        linked: HashSet::new(),
        folders: Vec::new(),
        extras: BTreeMap::new(),
    };
    stamps.take(&compiled.files)?;
    // Folders first: a folder's stamp also answers for every path below it.
    let is_folder =
        |digest: &CompiledDigest| matches!(digest, CompiledDigest::Dir | CompiledDigest::Link(_));
    let (folders, files): (Vec<_>, Vec<_>) = stamps
        .files
        .clone()
        .into_iter()
        .partition(|(_, digest)| is_folder(digest));
    for (path, digest) in folders.iter().chain(&files) {
        stamps.add(path, digest)?;
    }
    Ok(stamps.extras.into_values().collect())
}

/// The regular files the declared inventory already holds, as absolute paths.
fn inventory_files(root: &Path, stamps: &[InputStamp]) -> HashSet<PathBuf> {
    stamps
        .iter()
        .map(InputStamp::key)
        .filter(|(_, kind)| {
            matches!(
                kind,
                InputKind::Content
                    | InputKind::NativeContent
                    | InputKind::FileBytes
                    | InputKind::Executable
            )
        })
        .map(|(path, _)| root.join(path))
        .collect()
}

struct Stamps<'a> {
    root: &'a Path,
    /// What the build recorded, by paths without `..`.
    files: BTreeMap<PathBuf, &'a CompiledDigest>,
    /// Those of `files` that the build reached through a link before a `..`.
    linked: HashSet<PathBuf>,
    output_dirs: Vec<PathBuf>,
    external_dirs: Vec<PathBuf>,
    inventory: HashSet<PathBuf>,
    /// The watched folders already stamped, as the build named them.
    folders: Vec<PathBuf>,
    extras: BTreeMap<(PathBuf, InputKind), InputStamp>,
}

impl<'a> Stamps<'a> {
    /// Gives each recorded path the form without `..`, so that a path below a folder can be told by
    /// its name. `..` means the folder above only after the links before it are followed, so those
    /// links are stamped.
    fn take(&mut self, files: &'a BTreeMap<PathBuf, CompiledDigest>) -> Result<(), String> {
        let mut folders: HashMap<&Path, ResolvedCompiled> = HashMap::new();
        for (path, digest) in files {
            let mut plain = path.clone();
            if path.components().any(|part| part == Component::ParentDir) {
                // The last name stays, because what it names can be a link itself.
                let (folder, name) = match (path.parent(), path.file_name()) {
                    (Some(folder), Some(name)) => (folder, Some(name)),
                    _ => (path.as_path(), None),
                };
                if !folders.contains_key(folder) {
                    let resolved = resolve_compiled_links(self.root, folder)?;
                    self.links(&resolved.links);
                    folders.insert(folder, resolved);
                }
                plain = folders[folder].path.clone();
                plain.extend(name);
                if !folders[folder].links.is_empty() {
                    self.linked.insert(plain.clone());
                }
            }
            match self.files.insert(plain, digest) {
                Some(other) if other != digest => return Err(changed(path)),
                _ => {}
            }
        }
        Ok(())
    }

    fn links(&mut self, links: &[(PathBuf, OsString)]) {
        for (link, text) in links {
            self.extras.insert(
                (link.clone(), InputKind::CompiledLink),
                InputStamp::compiled_link(link.clone(), text),
            );
        }
    }

    fn add(&mut self, path: &Path, digest: &CompiledDigest) -> Result<(), String> {
        if self.folders.iter().any(|folder| path.starts_with(folder)) || self.is_outside(path) {
            return Ok(());
        }
        // The key covers what a link in the checkout reaches in the registry, but not the link.
        let resolved = resolve_compiled_links(self.root, path)?;
        self.links(&resolved.links);
        if self.is_outside(&resolved.path) {
            return Ok(());
        }
        // The run has checked that each file the inventory holds did not change. Behind a link, the
        // build may have read another file.
        let direct = resolved.links.is_empty() && !self.linked.contains(path);
        if direct
            && matches!(digest, CompiledDigest::File(_))
            && self.inventory.contains(&resolved.path)
        {
            return Ok(());
        }
        match digest {
            CompiledDigest::Dir => self.folder(path, resolved.path),
            CompiledDigest::Link(text) => {
                let now = std::fs::read_link(path);
                if now.is_ok_and(|now| now.to_string_lossy() == text.as_str()) {
                    self.behind_link(path, resolved.path)
                } else {
                    Err(changed(path))
                }
            }
            CompiledDigest::File(bytes) => self.file(path, resolved.path, Some(*bytes)),
            CompiledDigest::Absent => self.file(path, resolved.path, None),
        }
    }

    /// Downloaded crates and the toolchain, which the key covers.
    fn is_outside(&self, path: &Path) -> bool {
        self.external_dirs.iter().any(|dir| path.starts_with(dir))
    }

    /// A file the build read, or with no `recorded` bytes, one it looked for and did not find.
    fn file(
        &mut self,
        path: &Path,
        resolved: PathBuf,
        recorded: Option<[u8; 32]>,
    ) -> Result<(), String> {
        let (stamp, now) = InputStamp::compiled_file(resolved.clone())
            .map_err(|why| format!("{} could not be read ({why})", path.display()))?;
        if now != recorded {
            return Err(changed(path));
        }
        if recorded.is_none() || !self.inventory.contains(&resolved) {
            self.extras
                .insert((resolved, InputKind::CompiledBytes), stamp);
        }
        Ok(())
    }

    /// The build found a link that reached a folder or nothing at all.
    fn behind_link(&mut self, path: &Path, resolved: PathBuf) -> Result<(), String> {
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => self.folder(path, resolved),
            Err(why) if is_absent(&why) && self.below(path).next().is_none() => {
                self.file(path, resolved, None)
            }
            Err(_) => Err(changed(path)),
        }
    }

    fn folder(&mut self, path: &Path, resolved: PathBuf) -> Result<(), String> {
        if self
            .output_dirs
            .iter()
            .any(|dir| dir.starts_with(&resolved) && dir.exists())
        {
            return Err(format!(
                "watched folder {} holds a build output folder",
                path.display()
            ));
        }
        let (stamp, mut live) = InputStamp::compiled_dir(self.root, resolved.clone())?;
        let mut same = true;
        for (name, recorded) in self.below(path) {
            same &= match (live.remove(name), recorded) {
                (Some(WatchedEntry::Dir), CompiledDigest::Dir) => true,
                (Some(WatchedEntry::File(now)), CompiledDigest::File(then)) => now == *then,
                (Some(WatchedEntry::Link(now)), CompiledDigest::Link(then)) => now == *then,
                _ => false,
            };
        }
        if !same || !live.is_empty() {
            return Err(changed(path));
        }
        self.folders.push(path.to_path_buf());
        self.extras
            .insert((resolved, InputKind::CompiledDir), stamp);
        Ok(())
    }

    /// What the build recorded below `folder`, by path below it.
    fn below<'b>(
        &'b self,
        folder: &'b Path,
    ) -> impl Iterator<Item = (&'b Path, &'b CompiledDigest)> {
        self.files.iter().filter_map(move |(path, digest)| {
            let name = path.strip_prefix(folder).ok()?;
            (!name.as_os_str().is_empty()).then_some((name, *digest))
        })
    }
}

fn changed(path: &Path) -> String {
    format!("{} changed after the build read it", path.display())
}

fn with_canonical(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    dirs.into_iter()
        .flat_map(|dir| [fastgate_base::path::canonical(&dir).ok(), Some(dir)])
        .flatten()
        .collect()
}

/// Where Cargo keeps downloaded crates, and the compiler's own library sources. The lockfile and
/// the toolchain's report key them. A folder that holds the checkout is none of these.
fn registry_and_toolchain_dirs(
    root: &Path,
    stamps: &[InputStamp],
    launched: &BTreeMap<String, String>,
) -> Vec<PathBuf> {
    let mut raw = Vec::new();
    let home = launched
        .get("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let cargo_home = launched
        .get("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CARGO_HOME").map(PathBuf::from))
        .or_else(|| home.as_ref().map(|h| h.join(".cargo")));
    if let Some(ch) = cargo_home {
        raw.push(ch.join("registry"));
        raw.push(ch.join("git"));
    }
    let rustup_home = launched
        .get("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("RUSTUP_HOME").map(PathBuf::from))
        .or_else(|| home.as_ref().map(|h| h.join(".rustup")));
    if let Some(rh) = rustup_home {
        raw.push(rh.join("toolchains"));
    }
    for stamp in stamps {
        let (path, kind) = stamp.key();
        if !matches!(kind, InputKind::Executable | InputKind::NativeContent) {
            continue;
        }
        let is_rustc = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|n| n == "rustc" || n == "rustc.exe");
        if is_rustc
            && let Some(bin) = path.parent()
            && bin.file_name().and_then(std::ffi::OsStr::to_str) == Some("bin")
            && let Some(prefix) = bin.parent()
        {
            raw.push(prefix.join("lib/rustlib"));
        }
    }
    let mut dirs = with_canonical(raw);
    dirs.retain(|dir| !root.starts_with(dir));
    dirs
}
