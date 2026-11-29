//! The config files a unit's tool may read, found as the tool finds them: every config name the
//! tool looks for in each folder above each file it checks, up to the filesystem root; the files
//! those configs extend; the user's own config; and any file the project's arguments name.
//!
//! Each candidate is listed whether or not it exists, so a snapshot sees a config created or
//! deleted. A config that makes the tool read files no listing names, such as a plugin that resolves
//! imports through installed packages, or a config written as code, leaves the unit uncached.

use super::chains;
use crate::tool::Tool;
use crate::unit::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What the configs of one unit's run come to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    /// Every candidate path, present or not: relative to the project root inside it, absolute
    /// outside it.
    pub paths: BTreeSet<String>,
    /// Why the run may not be kept, when a config or an argument makes the tool read files fast-gate
    /// cannot name.
    pub uncached: Option<String>,
}

/// The config files each tool looks for in a folder.
fn names(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Ruff => &["pyproject.toml", "ruff.toml", ".ruff.toml"],
        Tool::Mypy => &["mypy.ini", ".mypy.ini", "pyproject.toml", "setup.cfg"],
        Tool::Oxlint => &[
            ".oxlintrc.json",
            ".oxlintrc.jsonc",
            "oxlint.config.ts",
            "package.json",
        ],
        Tool::Oxfmt => &[
            ".oxfmtrc.json",
            ".oxfmtrc.jsonc",
            "oxfmt.config.ts",
            ".editorconfig",
            ".prettierignore",
            ".gitignore",
            "package.json",
        ],
        Tool::Tsc => &["tsconfig.json", "package.json"],
    }
}

/// The candidates for `unit` over `files`, project-root paths of the files it checks.
pub fn resolve(unit: &Unit, root: &Path, files: &[String]) -> Resolved {
    let mut r = Resolved::default();
    for dir in folders(root, &unit.cwd(root), files) {
        for name in names(unit.tool) {
            let path = dir.join(name);
            if name.ends_with(".ts") && path.exists() {
                r.uncached = Some(format!(
                    "`{}` is a config written as code",
                    shown(root, &path)
                ));
            }
            r.paths.insert(shown(root, &path));
            follow(unit.tool, root, &path, &mut r);
        }
    }
    for path in user_configs(unit.tool) {
        r.paths.insert(shown(root, &path));
        follow(unit.tool, root, &path, &mut r);
    }
    for path in named_files(&unit.cwd(root), &unit.args) {
        r.paths.insert(shown(root, &path));
        follow(unit.tool, root, &path, &mut r);
    }
    if let Some(why) = chains::uncached_arguments(unit.tool, &unit.args) {
        r.uncached.get_or_insert(why);
    }
    r
}

/// Adds the files `config` extends, and notes a config that keeps the run uncached.
fn follow(tool: Tool, root: &Path, config: &Path, r: &mut Resolved) {
    match chains::extended(tool, config) {
        Ok(chain) => {
            for p in chain.files {
                r.paths.insert(shown(root, &p));
            }
            if let Some(why) = chain.uncached {
                r.uncached.get_or_insert(why);
            }
        }
        Err(why) => {
            let why = format!("`{}` could not be followed: {why}", shown(root, config));
            r.uncached.get_or_insert(why);
        }
    }
}

/// Every folder from each file's own up to the filesystem root, and from the tool's folder up.
fn folders(root: &Path, cwd: &Path, files: &[String]) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let starts = files
        .iter()
        .filter_map(|f| root.join(f).parent().map(Path::to_path_buf));
    for start in starts.chain([cwd.to_path_buf()]) {
        for dir in start.ancestors() {
            if !out.insert(dir.to_path_buf()) {
                break;
            }
        }
    }
    out
}

/// The user's own config, which Ruff reads when no project config sets a value.
fn user_configs(tool: Tool) -> Vec<PathBuf> {
    if tool != Tool::Ruff {
        return Vec::new();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.map(|b| names(tool).iter().map(|n| b.join("ruff").join(n)).collect())
        .unwrap_or_default()
}

/// Each file an argument names, as a word or after `=`, that exists from `cwd`.
fn named_files(cwd: &Path, args: &[String]) -> Vec<PathBuf> {
    args.iter()
        .flat_map(|a| [a.as_str(), a.split_once('=').map_or("", |(_, v)| v)])
        .filter(|w| !w.is_empty() && !w.starts_with('-'))
        .map(|w| cwd.join(w))
        .filter(|p| p.is_file())
        .collect()
}

/// A path relative to the project root when it is inside it, else absolute. A cache key holds only
/// relative paths, so every worktree of a project shares its entries.
pub fn shown(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(tool: Tool, args: &[&str]) -> Unit {
        Unit {
            name: "u".into(),
            tool,
            root: "app".into(),
            paths: vec![],
            launcher: vec!["x".into()],
            version: "1".into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    #[test]
    fn every_folder_up_to_the_filesystem_root_is_a_candidate() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/pkg")).expect("mkdir");
        std::fs::write(root.join("app/rules.toml"), "").expect("rules");
        let r = resolve(
            &unit(Tool::Ruff, &["--config", "rules.toml"]),
            root,
            &["app/pkg/a.py".into()],
        );
        for p in [
            "app/pkg/ruff.toml",
            "app/pyproject.toml",
            "pyproject.toml",
            "app/rules.toml",
        ] {
            assert!(r.paths.contains(p), "{p} in {:?}", r.paths);
        }
        let outside = root.parent().expect("parent").join("pyproject.toml");
        assert!(r.paths.contains(outside.to_str().expect("utf-8")));
        assert_eq!(r.uncached, None);
    }

    #[test]
    fn a_config_written_as_code_keeps_the_run_uncached() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(dir.path().join("app/src")).expect("mkdir");
        std::fs::write(dir.path().join("app/oxlint.config.ts"), "").expect("code");
        let r = resolve(
            &unit(Tool::Oxlint, &[]),
            dir.path(),
            &["app/src/a.ts".into()],
        );
        assert!(r.uncached.is_some_and(|w| w.contains("oxlint.config.ts")));
    }
}
