//! Advisory counts from tracked Cargo manifests and integration entry points.

#[cfg(target_os = "linux")]
use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use toml::{Table, Value};

const MANIFEST_LIMIT: usize = 1024 * 1024;

type Entries<'a> = BTreeMap<&'a str, &'a Path>;

/// A hint for each tracked Cargo package with two or more integration-test binaries, which one
/// test binary with modules would make much smaller.
pub fn hints(root: &Path, tracked: &[String]) -> Vec<String> {
    let Some(dir) = ProjectFiles::open(root) else {
        return Vec::new();
    };
    let files: BTreeSet<_> = tracked.iter().map(Path::new).collect();
    let mut discovered = BTreeMap::<_, Entries<'_>>::new();
    for &path in &files {
        if let Some((package, name)) = automatic_target(path) {
            discovered.entry(package).or_default().insert(name, path);
        }
    }
    files
        .iter()
        .filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"))
        .filter_map(|path| package_hint(&dir, path, &files, &discovered))
        .collect()
}

fn automatic_target(path: &Path) -> Option<(&Path, &str)> {
    if path.extension()? != "rs" {
        return None;
    }
    let parent = path.parent()?;
    if parent.file_name().is_some_and(|name| name == "tests") {
        return Some((parent.parent()?, identifier(path.file_stem()?.to_str()?)?));
    }
    if path.file_name()? == "main.rs" {
        let tests = parent.parent()?;
        if tests.file_name()? == "tests" {
            return Some((tests.parent()?, identifier(parent.file_name()?.to_str()?)?));
        }
    }
    None
}

fn identifier(name: &str) -> Option<&str> {
    (!name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some(name)
}

fn package_hint(
    root: &ProjectFiles,
    manifest: &Path,
    files: &BTreeSet<&Path>,
    discovered: &BTreeMap<&Path, Entries<'_>>,
) -> Option<String> {
    let doc = read_manifest(root, manifest)?;
    let package = doc.get("package")?.as_table()?;
    let name = identifier(package.get("name")?.as_str()?)?;
    let folder = manifest.parent()?;
    let inferred = discovered.get(folder).cloned().unwrap_or_default();
    let mut automatic = if auto_tests(root, folder, &doc, package, files) {
        inferred.clone()
    } else {
        Entries::new()
    };
    let explicit = explicit_targets(&doc, folder, files, &inferred, &mut automatic)?;
    let count = automatic
        .into_values()
        .chain(explicit)
        .filter(|path| regular(root, path).is_some())
        .count();
    (count >= 2).then(|| {
        format!(
            "{name} ({}) has {count} tracked integration-test binaries. Consider one `tests/main.rs`  with modules. The fastgate CLI measured an 83% drop in combined integration binary size (320 MB to 55 MB).",
            manifest.to_string_lossy().escape_debug()
        )
    })
}

fn auto_tests(
    root: &ProjectFiles,
    folder: &Path,
    doc: &Table,
    package: &Table,
    files: &BTreeSet<&Path>,
) -> bool {
    if let Some(value) = package.get("autotests") {
        return value.as_bool() == Some(true);
    }
    if !["lib", "bin", "example", "test", "bench"]
        .into_iter()
        .any(|key| doc.contains_key(key))
    {
        return true;
    }
    let edition = package.get("edition");
    if let Some(edition) = edition.and_then(Value::as_str) {
        return modern(edition);
    }
    edition
        .and_then(|value| value.get("workspace"))
        .and_then(Value::as_bool)
        == Some(true)
        && inherited_modern_edition(root, folder, doc, package, files).unwrap_or(false)
}

fn modern(edition: &str) -> bool {
    matches!(edition, "2018" | "2021" | "2024")
}

fn inherited_modern_edition(
    root: &ProjectFiles,
    folder: &Path,
    doc: &Table,
    package: &Table,
    files: &BTreeSet<&Path>,
) -> Option<bool> {
    let edition = |workspace: &Value| {
        workspace
            .get("package")
            .and_then(|package| package.get("edition"))
            .and_then(Value::as_str)
            .map(modern)
    };
    if let Some(workspace) = doc.get("workspace") {
        return edition(workspace);
    }
    if let Some(workspace) = package.get("workspace") {
        let manifest = rooted_join(folder, workspace.as_str()?)?.join("Cargo.toml");
        let tracked = files.get(manifest.as_path())?;
        let doc = read_manifest(root, tracked)?;
        return edition(doc.get("workspace")?);
    }
    for ancestor in folder.ancestors().skip(1) {
        let manifest = ancestor.join("Cargo.toml");
        if let Some(path) = files.get(manifest.as_path()) {
            let doc = read_manifest(root, path)?;
            if let Some(workspace) = doc.get("workspace") {
                return edition(workspace);
            }
        }
    }
    None
}

fn rooted_join(folder: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = folder.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => path.push(name),
            Component::ParentDir if path.pop() => {}
            _ => return None,
        }
    }
    Some(path)
}

fn explicit_targets<'a>(
    doc: &Table,
    folder: &Path,
    files: &BTreeSet<&'a Path>,
    inferred: &Entries<'a>,
    automatic: &mut Entries<'a>,
) -> Option<Vec<&'a Path>> {
    let mut explicit = Vec::new();
    if let Some(tests) = doc.get("test") {
        for test in tests.as_array()? {
            let name = identifier(test.get("name")?.as_str()?)?;
            automatic.remove(name);
            let path = match test.get("path") {
                Some(value) => files
                    .get(rooted_join(folder, value.as_str()?)?.as_path())
                    .copied(),
                None => inferred.get(name).copied(),
            };
            if let Some(path) = path {
                automatic.retain(|_, p| *p != path);
                if is_libtest(test) {
                    explicit.push(path);
                }
            }
        }
    }
    Some(explicit)
}

fn is_libtest(test: &Value) -> bool {
    test.get("test").is_none_or(|v| v.as_bool() == Some(true))
        && test
            .get("harness")
            .is_none_or(|v| v.as_bool() == Some(true))
        && test
            .get("required-features")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
}

fn read_manifest(root: &ProjectFiles, path: &Path) -> Option<Table> {
    let bytes = fastgate_base::fs::regular::read_from(regular(root, path)?, MANIFEST_LIMIT).ok()?;
    toml::from_str(&String::from_utf8(bytes).ok()?).ok()
}

fn regular(root: &ProjectFiles, path: &Path) -> Option<File> {
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    root.regular(path)
}

struct ProjectFiles {
    #[cfg(not(target_os = "linux"))]
    root: PathBuf,
    folder: File,
}

impl ProjectFiles {
    fn open(root: &Path) -> Option<Self> {
        #[cfg(target_os = "linux")]
        let folder = File::from(
            open(
                root,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?,
        );
        #[cfg(not(target_os = "linux"))]
        let folder = fastgate_base::fs::regular::open_plain_dir(root).ok()?;
        Some(Self {
            #[cfg(not(target_os = "linux"))]
            root: root.to_owned(),
            folder,
        })
    }

    #[cfg(target_os = "linux")]
    fn regular(&self, path: &Path) -> Option<File> {
        let fd = openat2(
            &self.folder,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )
        .ok()?;
        let file = File::from(fd);
        file.metadata().ok()?.is_file().then_some(file)
    }

    #[cfg(not(target_os = "linux"))]
    fn regular(&self, path: &Path) -> Option<File> {
        use fastgate_base::fs::{file, inspect};

        if !inspect::regular(&self.root, path).ok()? {
            return None;
        }
        let full = self.root.join(path);
        let opened = fastgate_base::fs::regular::open(&full).ok()??;
        let same_root = file::id_at(&self.root).ok()? == file::id_from_file(&self.folder).ok()?;
        let same_file = file::id_at(&full).ok()? == file::id_from_file(&opened).ok()?;
        (same_root && same_file && inspect::regular(&self.root, path).ok()?).then_some(opened)
    }
}
