//! Config files to watch for edits during a check, including known names and inherited settings.

use super::chains;
use fastgate_workspace::check::Tool;
use fastgate_workspace::check::Unit;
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
        Tool::Ty => &["ty.toml", "pyproject.toml", ".gitignore", ".ignore"],
        Tool::Mypy => &["mypy.ini", ".mypy.ini", "pyproject.toml", "setup.cfg"],
        Tool::Oxlint => &[
            ".oxlintrc.json",
            ".oxlintrc.jsonc",
            "oxlint.config.ts",
            "package.json",
            ".eslintignore",
            ".gitignore",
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
        Tool::Clippy | Tool::Rustfmt => &[],
    }
}

/// Find JS typechecking enabled by a declared unit or the nearest project config.
pub fn javascript_typecheck<'a>(
    root: &Path,
    file: &str,
    units: impl IntoIterator<Item = &'a Unit>,
) -> Result<bool, String> {
    let explicit: BTreeSet<_> = units
        .into_iter()
        .filter_map(|unit| {
            unit.project_file
                .as_ref()
                .map(|file| unit.cwd(root).join(file))
        })
        .collect();
    let source = root.join(file);
    let Some(parent) = source.parent() else {
        return Ok(false);
    };
    for dir in parent.ancestors().take_while(|dir| dir.starts_with(root)) {
        let mut scoped = false;
        for config in explicit
            .iter()
            .filter(|config| config.parent() == Some(dir))
        {
            match chains::check_js(config, &source)? {
                Some(true) => return Ok(true),
                Some(false) => scoped = true,
                None => {}
            }
        }
        for name in ["tsconfig.json", "jsconfig.json"] {
            let path = dir.join(name);
            if path.try_exists().map_err(|error| error.to_string())? {
                return Ok(chains::check_js(&path, &source)?.unwrap_or(false));
            }
        }
        if scoped {
            return Ok(false);
        }
    }
    Ok(false)
}

/// The candidates for `unit` over `files`, project-root paths of the files it checks.
pub fn resolve(unit: &Unit, root: &Path, files: &[String]) -> Result<BTreeSet<String>, String> {
    if unit.tool.rust() {
        return super::rust::watch(unit, root, files);
    }
    let mut watched = BTreeSet::new();
    let dirs = folders(root, &unit.cwd(root), files);
    let defaults = dirs
        .iter()
        .flat_map(|dir| names(unit.tool).iter().map(move |name| dir.join(name)));
    let project = unit
        .project_file
        .as_ref()
        .map(|file| unit.cwd(root).join(file));
    let suppressions =
        (unit.tool == Tool::Oxlint).then(|| unit.cwd(root).join("oxlint-suppressions.json"));
    let git_exclude = (unit.tool == Tool::Ty && root.join(".git").is_dir())
        .then(|| root.join(".git/info/exclude"));
    let candidates = defaults
        .chain(git_exclude)
        .chain(suppressions)
        .chain(user_configs(unit.tool))
        .chain(named_files(unit, root, &dirs))
        .chain(project.iter().cloned());
    for path in candidates {
        let candidate = shown(root, &path);
        let mut chain = chains::Chain::default();
        let complete = chains::extended(
            unit.tool,
            &path,
            project.as_ref() == Some(&path),
            &mut chain,
        );
        let chain = chain
            .used
            .iter()
            .chain(&chain.missing)
            .map(|path| shown(root, path));
        if complete.is_err() {
            let known: Vec<_> = std::iter::once(candidate.clone()).chain(chain).collect();
            super::snapshot::check_configs(root, &known)?;
            return Err(format!("the config watch is incomplete for `{candidate}`"));
        }
        watched.insert(candidate);
        watched.extend(chain);
    }
    Ok(watched)
}

/// The actual TypeScript project and its inherited configs within the observed watch.
pub(crate) fn typescript_project(
    unit: &Unit,
    root: &Path,
    before: &super::snapshot::Snapshot,
) -> Result<BTreeSet<String>, String> {
    let cwd = unit.cwd(root);
    let project = match &unit.project_file {
        Some(file) => Some(cwd.join(file)),
        None => cwd
            .ancestors()
            .map(|dir| dir.join("tsconfig.json"))
            .find(|file| before.has_file(&shown(root, file))),
    };
    let Some(project) = project else {
        return Ok(BTreeSet::new());
    };
    let mut chain = chains::Chain::default();
    chains::extended(Tool::Tsc, &project, true, &mut chain)?;
    chain.used.push(project);
    let configs: BTreeSet<_> = chain.used.iter().map(|file| shown(root, file)).collect();
    if configs.iter().any(|file| !before.has_file(file))
        || chain
            .missing
            .iter()
            .map(|file| shown(root, file))
            .any(|file| !before.contains(&file) || before.has_file(&file))
    {
        return Err("the TypeScript project chain was not observed before launch".into());
    }
    Ok(configs)
}

/// The absent preferred spellings for explicit external TypeScript extends.
pub(crate) fn external_typescript_candidates(
    unit: &Unit,
    root: &Path,
    project: &BTreeSet<String>,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut candidates = BTreeSet::new();
    for name in project {
        let mut chain = chains::Chain::default();
        chains::extended(unit.tool, &root.join(name), true, &mut chain)?;
        candidates.extend(
            chain
                .missing
                .into_iter()
                .filter(|path| !path.starts_with(root)),
        );
    }
    Ok(candidates)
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
        Tool::Ty => xdg
            .or_else(|| home.map(|p| p.join(".config")))
            .into_iter()
            .map(|p| p.join("ty/ty.toml"))
            .collect(),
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

/// Files explicitly named by the tool's options are config inputs.
fn named_files(unit: &Unit, root: &Path, dirs: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let mut args = unit.args.iter();
    let mut files = Vec::new();
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(f, v)| (f, Some(v)));
        if !file_option(unit.tool, flag) {
            continue;
        }
        let Some(value) = value
            .or_else(|| args.next().map(String::as_str))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let path = unit.cwd(root).join(value);
        if unit.tool == Tool::Ruff && value.contains('=') && !path.is_file() {
            continue; // Inline Ruff config, not a filesystem path.
        }
        // Oxlint gives its walker the option as a custom ignore name in every directory.
        if unit.tool == Tool::Oxlint && flag == "--ignore-path" && Path::new(value).is_relative() {
            files.extend(dirs.iter().map(|dir| dir.join(value)));
        }
        files.push(path);
    }
    files
}

fn file_option(tool: Tool, flag: &str) -> bool {
    match tool {
        Tool::Ruff => flag == "--config",
        Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::Clippy | Tool::Rustfmt => false,
        Tool::Oxlint | Tool::Oxfmt => {
            matches!(flag, "-c" | "--config" | "--ignore-path" | "--tsconfig")
        }
    }
}

/// A path relative to the project root when it is inside it, else absolute.
pub fn shown(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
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
            launcher: vec![],
            executable: None,
            version: "1".into(),
            project_file: None,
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
        )
        .expect("complete config watch");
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
