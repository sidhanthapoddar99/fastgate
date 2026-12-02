//! Which `.config/nextest.toml` nextest reads for a target: the one at the Cargo workspace root,
//! found the way Cargo finds the root. fast-gate passes that file to nextest by name, so the file
//! it checks is the file nextest reads.

use std::path::{Component, Path, PathBuf};
use toml::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum Discovery {
    Unreadable(String),
    Invalid(String),
}

/// The Cargo workspace root of the package or workspace at `manifest`, a path under `root`: the
/// manifest's own folder when it declares `[workspace]`, the folder its `package.workspace` names,
/// else the nearest folder above with a `Cargo.toml` that declares `[workspace]` and does not
/// exclude it, else the manifest's own folder.
pub fn root_of(root: &Path, manifest: &str) -> Result<PathBuf, Discovery> {
    let manifest = normal(&root.join(manifest));
    let own = manifest
        .parent()
        .ok_or_else(|| Discovery::Invalid(format!("{} has no folder", manifest.display())))?
        .to_path_buf();
    let doc = read(&manifest)?;
    if doc.get("workspace").is_some() {
        return Ok(own);
    }
    if let Some(named) = doc
        .get("package")
        .and_then(|p| p.get("workspace"))
        .and_then(Value::as_str)
    {
        let workspace = normal(&own.join(named));
        read(&workspace.join("Cargo.toml"))?;
        return Ok(workspace);
    }
    for dir in own.ancestors().skip(1) {
        let candidate = dir.join("Cargo.toml");
        if !is_file(&candidate)? {
            continue;
        }
        let ws = read(&candidate)?;
        let Some(table) = ws.get("workspace") else {
            continue;
        };
        return Ok(if excludes(table, dir, &own) {
            own
        } else {
            dir.to_path_buf()
        });
    }
    Ok(own)
}

/// The nextest config at the workspace root of `manifest`, when there is one.
pub fn config_for(root: &Path, manifest: &str) -> Result<Option<PathBuf>, Discovery> {
    let (path, exists) = config_path(root, manifest)?;
    Ok(exists.then_some(path))
}

pub(super) fn config_path(root: &Path, manifest: &str) -> Result<(PathBuf, bool), Discovery> {
    let folder = root_of(root, manifest)?.join(".config");
    let file = folder.join("nextest.toml");
    let exists = entry_is(&folder, "directory", |m| m.is_dir())? && is_file(&file)?;
    Ok((file, exists))
}

/// Whether a file is at `path`: `Ok(false)` only when no entry of that name is there. Something
/// else in its place, a link whose target cannot be reached, or a path that cannot be looked at
/// is an error, never taken for absence, because nextest would then run with settings nobody
/// checked.
fn is_file(path: &Path) -> Result<bool, Discovery> {
    entry_is(path, "file", |m| m.is_file())
}

fn entry_is(
    path: &Path,
    kind: &str,
    valid: impl FnOnce(&std::fs::Metadata) -> bool,
) -> Result<bool, Discovery> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(Discovery::Unreadable(format!(
                "{} could not be looked at: {e}",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    match std::fs::metadata(path) {
        Ok(m) if valid(&m) => Ok(true),
        Ok(_) => Err(Discovery::Unreadable(format!(
            "{} is there but is not a {kind}",
            path.display()
        ))),
        Err(e) => Err(Discovery::Unreadable(format!(
            "{} is there, but what it names could not be reached: {e}",
            path.display()
        ))),
    }
}

fn read(path: &Path) -> Result<Value, Discovery> {
    read_toml(path).map(|(_, doc)| doc).map_err(|mut error| {
        let why = match &mut error {
            Discovery::Unreadable(why) | Discovery::Invalid(why) => why,
        };
        *why = format!("{}: {why}", path.display());
        error
    })
}

pub(super) fn read_toml(path: &Path) -> Result<(String, Value), Discovery> {
    let bytes = std::fs::read(path)
        .map_err(|e| Discovery::Unreadable(format!("it could not be read: {e}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| Discovery::Invalid(format!("it is not UTF-8: {e}")))?;
    let doc = toml::from_str(&text)
        .map_err(|e| Discovery::Invalid(format!("it is not valid TOML: {}", e.message())))?;
    Ok((text, doc))
}

/// Whether the workspace at `dir` lists `package` under `exclude`.
fn excludes(table: &Value, dir: &Path, package: &Path) -> bool {
    table
        .get("exclude")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|e| package.starts_with(normal(&dir.join(e))))
}

/// `path` with `.` and `..` resolved by text, as Cargo resolves manifest paths.
pub(super) fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("tempdir");
        for (path, text) in files {
            let p = d.path().join(path);
            std::fs::create_dir_all(p.parent().expect("folder")).expect("mkdir");
            std::fs::write(p, text).expect("write");
        }
        d
    }

    #[test]
    fn a_member_finds_the_workspace_root_above_it_not_the_nearest_config() {
        let d = tree(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n"),
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/.config/nextest.toml", ""),
            (".config/nextest.toml", ""),
        ]);
        let found = config_for(d.path(), "crates/a/Cargo.toml").expect("found");
        assert_eq!(found, Some(d.path().join(".config/nextest.toml")));
    }

    #[test]
    fn an_excluded_package_and_a_named_workspace_are_followed() {
        let d = tree(&[
            ("Cargo.toml", "[workspace]\nexclude = [\"tools\"]\n"),
            ("tools/x/Cargo.toml", "[package]\nname = \"x\"\n"),
            ("w/Cargo.toml", "[workspace]\n"),
            (
                "p/Cargo.toml",
                "[package]\nname = \"p\"\nworkspace = \"../w\"\n",
            ),
        ]);
        assert_eq!(
            root_of(d.path(), "tools/x/Cargo.toml"),
            Ok(d.path().join("tools/x"))
        );
        assert_eq!(root_of(d.path(), "p/Cargo.toml"), Ok(d.path().join("w")));
        assert_eq!(
            root_of(d.path(), "./w/../Cargo.toml"),
            Ok(d.path().to_path_buf())
        );
    }

    #[test]
    fn a_manifest_that_cannot_be_read_is_an_error() {
        let d = tree(&[("Cargo.toml", "not = = toml")]);
        assert!(root_of(d.path(), "Cargo.toml").is_err());
        assert!(root_of(d.path(), "missing/Cargo.toml").is_err());
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_config_that_is_not_a_file_or_cannot_be_looked_at_is_never_absent() {
        let d = tempfile::tempdir().expect("tempdir");
        std::fs::write(d.path().join("Cargo.toml"), "[workspace]\n").expect("write");
        let config = d.path().join(".config/nextest.toml");
        std::fs::create_dir_all(&config).expect("a folder in its place");
        assert!(
            config_for(d.path(), "Cargo.toml").is_err(),
            "a folder is not absence"
        );
        std::fs::remove_dir(&config).expect("rmdir");
        let folder = d.path().join(".config");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let found = config_for(d.path(), "Cargo.toml");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(
            found.is_err(),
            "a folder that cannot be looked into is not absence: {found:?}"
        );
    }

    #[test]
    fn a_config_that_is_a_link_to_nothing_is_never_absent() {
        let d = tempfile::tempdir().expect("temp");
        std::fs::write(d.path().join("Cargo.toml"), "[workspace]\n").expect("write");
        std::fs::create_dir_all(d.path().join(".config")).expect("mkdir");
        let gone = d.path().join("gone.toml");
        std::os::unix::fs::symlink(&gone, d.path().join(".config/nextest.toml")).expect("link");
        let found = config_for(d.path(), "Cargo.toml");
        assert!(found.is_err(), "a dangling link is no absence: {found:?}");
    }
}

#[cfg(test)]
mod parent_tests {
    use super::*;

    #[test]
    fn a_dangling_nextest_config_directory_is_an_observation_failure() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").expect("manifest");
        std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join(".config"))
            .expect("link");
        assert!(config_for(dir.path(), "Cargo.toml").is_err());
    }
}
