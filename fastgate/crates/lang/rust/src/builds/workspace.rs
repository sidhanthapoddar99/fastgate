// Find the workspace root for Cargo's build placement.

use std::path::{Component, Path, PathBuf};
use toml::Value;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Discovery {
    Unreadable(String),
    Invalid(String),
}

/// The Cargo workspace root of the package or workspace at `manifest`, a path under `root`: the
/// manifest's own folder when it declares `[workspace]`, the folder its `package.workspace` names,
/// else the nearest folder above with a `Cargo.toml` that declares `[workspace]` and does not
/// exclude it, else the manifest's own folder.
pub(super) fn root_of(root: &Path, manifest: &str) -> Result<PathBuf, Discovery> {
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

/// Whether a file is at `path`: `Ok(false)` only when no entry of that name is there. Something
/// else in its place, a link whose target cannot be reached, or a path that cannot be looked at
/// is an error. Build placement requires a known workspace root.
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

fn read_toml(path: &Path) -> Result<(String, Value), Discovery> {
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
fn normal(path: &Path) -> PathBuf {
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
    fn a_member_finds_its_workspace_root() {
        let d = tree(&[
            ("Cargo.toml", "[workspace]"),
            (
                "crates/a/Cargo.toml",
                "[package]
name = 'a'",
            ),
        ]);
        assert_eq!(
            root_of(d.path(), "crates/a/Cargo.toml"),
            Ok(d.path().to_path_buf())
        );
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
