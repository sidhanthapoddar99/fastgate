//! Config files to watch for edits during a check, including known names and inherited settings.

use super::chains;
use crate::tool::Tool;
use crate::unit::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The config files each tool looks for in a folder.
fn names(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Ruff => &[
            "pyproject.toml",
            "ruff.toml",
            ".ruff.toml",
            ".gitignore",
            ".ignore",
        ],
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
pub fn resolve(unit: &Unit, root: &Path, files: &[String]) -> BTreeSet<String> {
    let mut watched = BTreeSet::new();
    let defaults = folders(root, &unit.cwd(root), files)
        .into_iter()
        .flat_map(|dir| names(unit.tool).iter().map(move |name| dir.join(name)));
    let candidates = defaults.chain(user_configs(unit.tool)).chain(named_files(
        &unit.cwd(root),
        unit.launcher.iter().skip(1).chain(&unit.args),
    ));
    for path in candidates {
        watched.insert(shown(root, &path));
        // The native tool diagnoses malformed configs. Valid known extends also get watched.
        if let Ok(extended) = chains::extended(unit.tool, &path) {
            watched.extend(extended.iter().map(|path| shown(root, path)));
        }
    }
    watched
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

/// User configuration candidates the tool can use when no project config takes precedence.
fn user_configs(tool: Tool) -> Vec<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match tool {
        Tool::Ruff => xdg
            .or_else(|| home.map(|h| h.join(".config")))
            .map(|base| {
                names(tool)
                    .iter()
                    .map(|name| base.join("ruff").join(name))
                    .collect()
            })
            .unwrap_or_default(),
        Tool::Mypy => {
            let xdg = xdg.map(|p| p.join("mypy/config"));
            let home = home
                .into_iter()
                .flat_map(|p| [p.join(".config/mypy/config"), p.join(".mypy.ini")]);
            xdg.into_iter().chain(home).collect()
        }
        _ => Vec::new(),
    }
}

/// Each file an argument names, as a word or after `=`, that exists from `cwd`.
fn named_files<'a>(cwd: &Path, args: impl Iterator<Item = &'a String>) -> Vec<PathBuf> {
    args.flat_map(|a| [a.as_str(), a.split_once('=').map_or("", |(_, v)| v)])
        .filter(|w| !w.is_empty() && !w.starts_with('-'))
        .map(|w| cwd.join(w))
        .filter(|p| p.is_file())
        .collect()
}

/// A path relative to the project root when it is inside it, else absolute.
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
            assert!(r.contains(p), "{p} in {:?}", r);
        }
        let outside = root.parent().expect("parent").join("pyproject.toml");
        assert!(r.contains(outside.to_str().expect("utf-8")));
    }
}
