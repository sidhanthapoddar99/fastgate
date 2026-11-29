//! Which `.config/nextest.toml` nextest reads for a target: the one at the Cargo workspace root,
//! found the way Cargo finds the root. fast-gate passes that file to nextest by name, so the file
//! it checks is the file nextest reads.

use std::path::{Component, Path, PathBuf};
use toml::Value;

/// The Cargo workspace root of the package or workspace at `manifest`, a path under `root`: the
/// manifest's own folder when it declares `[workspace]`, the folder its `package.workspace` names,
/// else the nearest folder above with a `Cargo.toml` that declares `[workspace]` and does not
/// exclude it, else the manifest's own folder.
pub fn root_of(root: &Path, manifest: &str) -> Result<PathBuf, String> {
    let manifest = normal(&root.join(manifest));
    let own = manifest
        .parent()
        .ok_or_else(|| format!("{} has no folder", manifest.display()))?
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
        return Ok(normal(&own.join(named)));
    }
    for dir in own.ancestors().skip(1) {
        let candidate = dir.join("Cargo.toml");
        if !candidate.is_file() {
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
pub fn config_for(root: &Path, manifest: &str) -> Result<Option<PathBuf>, String> {
    let file = root_of(root, manifest)?.join(".config/nextest.toml");
    Ok(file.is_file().then_some(file))
}

fn read(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{} is not valid TOML: {e}", path.display()))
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
