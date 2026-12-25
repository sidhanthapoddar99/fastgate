//! Stamps what a Rust target's build read beyond the target's declared inventory: files, watched
//! folders and the links on the way to them.
//!
//! A pass answers for what the build read. So a stamp holds what the build recorded, and where
//! only the disk can give it, the disk must still hold what was recorded. Anything else stores
//! nothing.

use fastgate_base::fs::file::is_absent;
use fastgate_cache::declared::RunInputs;
use fastgate_cache::input::{
    InputKind, InputStamp, ResolvedCompiled, WatchedEntry, resolve_compiled_links,
};
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// What a build read beyond the target's inventory.
#[derive(Debug)]
pub(super) struct Extras {
    /// The stamps to store beside the inventory's own.
    pub stamps: Vec<InputStamp>,
    /// Those of the stamped paths that the compiler or a build script named, or that a named path
    /// led to. The rest are watched by default alone.
    pub named: BTreeSet<PathBuf>,
}

/// The stamps to store beside the inventory's own, or why this pass cannot be stored.
///
/// Files inside the checkout become relative paths on save; files outside stay absolute and bind
/// the pass to this checkout. `own` is the target's own `env` and `launched` all it ran with.
pub(super) fn extra_compiled_stamps(
    compiled: &CompiledInputs,
    root: &Path,
    after: &RunInputs,
    (own, launched): (&BTreeMap<String, String>, &BTreeMap<String, String>),
) -> Result<Extras, String> {
    stamp_all(compiled, root, after, (own, launched))
        .map_err(|why| format!("{why}, so the pass was not stored"))
}

fn stamp_all(
    compiled: &CompiledInputs,
    root: &Path,
    after: &RunInputs,
    (own, launched): (&BTreeMap<String, String>, &BTreeMap<String, String>),
) -> Result<Extras, String> {
    if let Some(why) = &compiled.refusal {
        return Err(why.clone());
    }
    let mut names = compiled.env_vars.iter();
    if let Some(name) = names.find(|name| super::key::env_is_unkeyed(name, own)) {
        return Err(format!(
            "the build reads `{name}`, which the pass key leaves out"
        ));
    }
    let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    let mut stamps = Stamps {
        output_dirs: with_canonical(compiled.output_dirs.iter().cloned()),
        external_dirs: registry_and_toolchain_dirs(&root, after.stamps(), launched),
        inventory: inventory_files(&root, after.stamps()),
        inputs: after,
        root: &root,
        files: BTreeMap::new(),
        linked: HashSet::new(),
        asked: HashSet::new(),
        folders: Vec::new(),
        named: BTreeSet::new(),
        extras: BTreeMap::new(),
    };
    stamps.take(compiled)?;
    // Folders first: a folder's stamp also answers for every path below it.
    let mut files: Vec<_> = stamps.files.clone().into_iter().collect();
    files.sort_by_key(|(_, digest)| {
        !matches!(digest, CompiledDigest::Dir | CompiledDigest::Link(_))
    });
    for (path, digest) in files {
        stamps.add(&path, digest)?;
    }
    Ok(Extras {
        stamps: stamps.extras.into_values().collect(),
        named: stamps.named,
    })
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
                    | InputKind::Named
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
    /// Those of `files` that something named, not only watched by default.
    asked: HashSet<PathBuf>,
    output_dirs: Vec<PathBuf>,
    external_dirs: Vec<PathBuf>,
    inventory: HashSet<PathBuf>,
    inputs: &'a RunInputs,
    /// The watched folders already stamped, as the build named them.
    folders: Vec<PathBuf>,
    named: BTreeSet<PathBuf>,
    extras: BTreeMap<(PathBuf, InputKind), InputStamp>,
}

impl<'a> Stamps<'a> {
    /// Gives each recorded path the form without `..`, so that a path below a folder can be told by
    /// its name. `..` means the folder above only after the links before it are followed, so those
    /// links are stamped.
    fn take(&mut self, compiled: &'a CompiledInputs) -> Result<(), String> {
        let mut folders: HashMap<&Path, ResolvedCompiled> = HashMap::new();
        for (path, digest) in &compiled.files {
            let asked = !compiled.by_default.contains(path);
            let mut plain = path.clone();
            if path.components().any(|part| part == Component::ParentDir) {
                // The last name stays, because what it names can be a link itself.
                let name = path.file_name();
                let folder = path.parent().filter(|_| name.is_some()).unwrap_or(path);
                if !folders.contains_key(folder) {
                    let resolved = resolve_compiled_links(self.root, folder)?;
                    self.links(&resolved.links, asked);
                    folders.insert(folder, resolved);
                }
                plain = folders[folder].path.clone();
                plain.extend(name);
                if !folders[folder].links.is_empty() {
                    self.linked.insert(plain.clone());
                }
            }
            if asked {
                self.asked.insert(plain.clone());
            }
            match self.files.insert(plain, digest) {
                Some(other) if other != digest => return Err(changed(path)),
                _ => {}
            }
        }
        Ok(())
    }

    fn links(&mut self, links: &[(PathBuf, OsString)], asked: bool) {
        for (link, text) in links {
            if asked {
                self.named.insert(link.clone());
            }
            self.extras.insert(
                (link.clone(), InputKind::CompiledLink),
                InputStamp::compiled_link(link.clone(), text),
            );
        }
    }

    fn add(&mut self, path: &Path, digest: &CompiledDigest) -> Result<(), String> {
        if self.is_outside(path) {
            return Ok(());
        }
        let asked = self.asked.contains(path);
        if let Some(folder) = self.folders.iter().find(|folder| path.starts_with(folder)) {
            // The folder's stamp holds the content. Its name stands for this one only if the
            // folder was named too.
            if asked && !self.asked.contains(folder) && !self.is_keyed(path) {
                self.named.insert(path.to_path_buf());
            }
            return Ok(());
        }
        // The key covers what a link in the checkout reaches in the registry, but not the link.
        let resolved = resolve_compiled_links(self.root, path)?;
        self.links(&resolved.links, asked);
        if self.is_outside(&resolved.path) {
            return Ok(());
        }
        // The run has checked that each file the inventory holds did not change. Behind a link, the
        // build may have read another file.
        let direct = resolved.links.is_empty() && !self.linked.contains(path);
        if direct && matches!(digest, CompiledDigest::File(_)) && self.is_keyed(&resolved.path) {
            return Ok(());
        }
        if asked && !self.is_keyed(&resolved.path) {
            self.named.insert(resolved.path.clone());
        }
        match digest {
            CompiledDigest::Dir => self.folder(path, resolved.path),
            CompiledDigest::Link(text) => {
                let now = std::fs::read_link(path);
                if !now.is_ok_and(|now| now.to_string_lossy() == text.as_str()) {
                    return Err(changed(path));
                }
                self.behind_link(path, resolved.path)
            }
            CompiledDigest::File(bytes) => self.file(path, resolved.path, Some(*bytes)),
            CompiledDigest::Absent => self.file(path, resolved.path, None),
        }
    }

    /// A file whose content is in the key already.
    fn is_keyed(&self, path: &Path) -> bool {
        self.inventory.contains(path) || self.inputs.lists(path)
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
        if recorded.is_none() || !self.is_keyed(&resolved) {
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
    let folder = |name: &str, default: &str| {
        let set = |name: &str| {
            let launched = launched.get(name).map(PathBuf::from);
            launched.or_else(|| std::env::var_os(name).map(PathBuf::from))
        };
        set(name).or_else(|| Some(set("HOME")?.join(default)))
    };
    let mut raw = Vec::new();
    if let Some(cargo) = folder("CARGO_HOME", ".cargo") {
        raw.extend([cargo.join("registry"), cargo.join("git")]);
    }
    raw.extend(folder("RUSTUP_HOME", ".rustup").map(|rustup| rustup.join("toolchains")));
    for (path, kind) in stamps.iter().map(InputStamp::key) {
        let is_program = matches!(kind, InputKind::Executable | InputKind::NativeContent);
        let is_rustc = path.ends_with("bin/rustc") || path.ends_with("bin/rustc.exe");
        if is_program
            && is_rustc
            && let Some(prefix) = path.ancestors().nth(2)
        {
            raw.push(prefix.join("lib/rustlib"));
        }
    }
    let mut dirs = with_canonical(raw);
    dirs.retain(|dir| !root.starts_with(dir));
    dirs
}
