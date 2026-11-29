//! Which files a unit's tool checks, and which files change its findings, chosen from the files git
//! tracks or would add. A linter walking its folders skips ignored files too, so both see one set;
//! the tool's own ignore rules still apply to the files it is given.

use crate::tool::Tool;
use crate::unit::Unit;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

/// The files the unit's tool checks: those under its paths, of a kind the tool reads, as
/// project-root paths, sorted. A path that is not a glob names a folder or one file.
pub fn checked(unit: &Unit, project_files: &[String]) -> Result<Vec<String>, String> {
    let globs = globs(unit)?;
    let plain: Vec<&str> = unit
        .paths
        .iter()
        .filter(|p| !is_glob(p))
        .map(|p| p.trim_end_matches('/'))
        .collect();
    let whole = unit.paths.is_empty() || plain.iter().any(|p| *p == "." || p.is_empty());
    Ok(project_files
        .iter()
        .filter(|f| reads(unit.tool, f))
        .filter(|f| {
            unit.from_root(f).is_some_and(|rel| {
                whole || globs.is_match(rel) || plain.iter().any(|p| under(rel, p))
            })
        })
        .cloned()
        .collect())
}

/// The files that change the unit's findings: each config or ignore file the tool reads, in the
/// unit's root, in the folders above it up to the project root, and anywhere below the root,
/// where a nested config takes over.
pub fn config_inputs(unit: &Unit, project_files: &[String]) -> Vec<String> {
    let names = unit.tool.config_names();
    let above: Vec<String> = folders_above(&unit.root);
    project_files
        .iter()
        .filter(|f| {
            let (folder, name) = f.rsplit_once('/').unwrap_or(("", f.as_str()));
            names.contains(&name)
                && (above.iter().any(|a| a == folder) || unit.from_root(f).is_some())
        })
        .cloned()
        .collect()
}

/// `root` and every folder above it, as project-root paths; the root itself is empty.
fn folders_above(root: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut at = String::new();
    for part in root.split('/').filter(|p| !p.is_empty()) {
        if !at.is_empty() {
            at.push('/');
        }
        at.push_str(part);
        out.push(at.clone());
    }
    out
}

fn is_glob(path: &str) -> bool {
    path.contains(['*', '?', '[', '{'])
}

fn under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn reads(tool: Tool, file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    tool.extensions().iter().any(|ext| {
        name.strip_suffix(ext)
            .is_some_and(|stem| stem.ends_with('.') && stem.len() > 1)
    })
}

/// The unit's glob paths, matched with `/` as a separator: `*` stays in one folder.
fn globs(unit: &Unit) -> Result<GlobSet, String> {
    let mut b = GlobSetBuilder::new();
    for p in unit.paths.iter().filter(|p| is_glob(p)) {
        let glob = GlobBuilder::new(p)
            .literal_separator(true)
            .build()
            .map_err(|e| format!("`{p}` is not a valid glob: {e}"))?;
        b.add(glob);
    }
    b.build().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(tool: Tool, root: &str, paths: &[&str]) -> Unit {
        Unit {
            name: "u".into(),
            tool,
            root: root.into(),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            launcher: vec!["x".into()],
            version: "1".into(),
            args: vec![],
        }
    }

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|f| (*f).to_owned()).collect()
    }

    #[test]
    fn a_unit_checks_its_folders_files_of_the_tools_kinds() {
        let all = files(&[
            "apps/web/src/a.ts",
            "apps/web/src/b.tsx",
            "apps/web/src/c.css",
            "apps/web/tests/t.ts",
            "apps/web2/src/x.ts",
            "apps/web/src/.ts",
        ]);
        let u = unit(Tool::Oxlint, "apps/web", &["src"]);
        assert_eq!(
            checked(&u, &all).expect("checked"),
            ["apps/web/src/a.ts", "apps/web/src/b.tsx"]
        );
        let u = unit(Tool::Oxlint, "apps/web", &[]);
        assert_eq!(checked(&u, &all).expect("whole").len(), 3);
    }

    #[test]
    fn a_glob_path_picks_its_files() {
        let all = files(&[
            "apps/web/a.ts",
            "apps/web/deep/b.mts",
            "apps/web/c.js",
            "apps/other/d.ts",
        ]);
        let u = unit(Tool::Oxfmt, "", &["apps/web/**/*.{ts,tsx,mts,cts}"]);
        assert_eq!(
            checked(&u, &all).expect("glob"),
            ["apps/web/a.ts", "apps/web/deep/b.mts"]
        );
        assert!(checked(&unit(Tool::Oxfmt, "", &["a/[b"]), &all).is_err());
    }

    #[test]
    fn config_inputs_are_above_the_root_and_anywhere_below_it() {
        let all = files(&[
            ".gitignore",
            "pyproject.toml",
            "apps/pyproject.toml",
            "apps/api/pyproject.toml",
            "apps/api/pkg/ruff.toml",
            "apps/other/pyproject.toml",
            "apps/api/readme.md",
        ]);
        let u = unit(Tool::Ruff, "apps/api", &["."]);
        assert_eq!(
            config_inputs(&u, &all),
            [
                ".gitignore",
                "pyproject.toml",
                "apps/pyproject.toml",
                "apps/api/pyproject.toml",
                "apps/api/pkg/ruff.toml"
            ]
        );
    }
}
