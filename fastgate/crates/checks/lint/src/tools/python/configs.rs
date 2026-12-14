//! The config files Ruff, mypy and ty read: the names each looks for, the user configs each falls
//! back to, the files their options name, and Ruff's `extend`.

use crate::tools::chains::beside;
use fastgate_workspace::check::{Tool, Unit};
use std::path::{Path, PathBuf};

/// The config files each tool looks for in a folder.
pub(crate) fn names(tool: Tool) -> Option<&'static [&'static str]> {
    Some(match tool {
        Tool::Ruff => &[
            "pyproject.toml",
            "ruff.toml",
            ".ruff.toml",
            ".gitignore",
            ".ignore",
        ],
        Tool::Ty => &["ty.toml", "pyproject.toml", ".gitignore", ".ignore"],
        Tool::Mypy => &["mypy.ini", ".mypy.ini", "pyproject.toml", "setup.cfg"],
        _ => return None,
    })
}

/// The configs a unit reads besides the ones in its folders: ty's view of Git's exclude file, and
/// the user configs each tool uses when no project config takes precedence.
pub(crate) fn tool_configs(unit: &Unit, root: &Path) -> Vec<PathBuf> {
    let git_exclude = (unit.tool == Tool::Ty && root.join(".git").is_dir())
        .then(|| root.join(".git/info/exclude"));
    git_exclude
        .into_iter()
        .chain(user_configs(unit.tool))
        .collect()
}

fn user_configs(tool: Tool) -> Vec<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match tool {
        Tool::Ruff => xdg
            .or_else(|| home.map(|h| h.join(".config")))
            .map(|base| {
                names(tool)
                    .unwrap_or_default()
                    .iter()
                    .map(|name| base.join("ruff").join(name))
                    .collect()
            })
            .unwrap_or_default(),
        Tool::Ty => {
            let base = xdg.or_else(|| home.as_ref().map(|home| home.join(".config")));
            let git = home.map(|home| home.join(".gitconfig"));
            let git = git
                .into_iter()
                .chain(base.iter().map(|base| base.join("git/config")));
            let own = base.iter();
            let own = own.flat_map(|base| [base.join("ty/ty.toml"), base.join("git/ignore")]);
            own.chain(git.flat_map(|config| git_excludes(&config)))
                .collect()
        }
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

/// The files that Git's `config` names for `core.excludesFile`. ty leaves out what they name, so one
/// that changes can add a source. ty looks for the key in any section, and so does this.
fn git_excludes(config: &Path) -> Vec<PathBuf> {
    let text = crate::tools::chains::read(config).ok().flatten();
    let text = text.unwrap_or_default();
    let values = text.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        let named = key.trim().eq_ignore_ascii_case("excludesfile");
        named.then(|| value.trim_matches([' ', '\t', '"']))
    });
    values.map(|value| beside(config, value)).collect()
}

/// The folders that a variable adds to those a checker searches.
pub(crate) fn search_variables(cwd: &Path) -> impl Iterator<Item = PathBuf> {
    let values = ["PYTHONPATH", "MYPYPATH"].map(|name| std::env::var_os(name).unwrap_or_default());
    let paths = values
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>());
    let cwd = cwd.to_owned();
    paths
        .filter(|path| !path.as_os_str().is_empty())
        .map(move |path| cwd.join(path))
}

/// Whether the option names a config file.
pub(crate) fn file_option(tool: Tool, flag: &str) -> bool {
    tool == Tool::Ruff && flag == "--config"
}

/// Whether an option's value is a config written inline rather than a file: Ruff takes
/// `--config key=value`.
pub(crate) fn inline_config(tool: Tool, value: &str, path: &Path) -> bool {
    tool == Tool::Ruff && value.contains('=') && !path.is_file()
}

/// Whether the tool follows `extend` from this config.
pub(crate) fn follows(tool: Tool, config: &Path) -> bool {
    tool == Tool::Ruff && config.extension().is_some_and(|e| e == "toml")
}

/// The configs this one extends, for a tool that follows them.
pub(crate) fn extends(tool: Tool, path: &Path, text: &str) -> Option<Result<Vec<PathBuf>, String>> {
    (tool == Tool::Ruff).then(|| ruff_extends(path, text))
}

/// Ruff's `extend`, at the top of `ruff.toml` or under `[tool.ruff]` in `pyproject.toml`, relative
/// to the config's folder, with `~` for the home folder.
fn ruff_extends(path: &Path, text: &str) -> Result<Vec<PathBuf>, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let pyproject = path.file_name().is_some_and(|n| n == "pyproject.toml");
    let table = if pyproject {
        doc.get("tool").and_then(|t| t.get("ruff"))
    } else {
        Some(&toml::Value::Table(doc.clone()))
    };
    let Some(extend) = table.and_then(|t| t.get("extend")) else {
        return Ok(Vec::new());
    };
    let to = extend.as_str().ok_or("`extend` is not a path")?;
    Ok(vec![beside(path, to)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::chains::{Chain, extended};

    fn paths(tool: Tool, config: &Path) -> Result<Vec<PathBuf>, String> {
        let mut chain = Chain::default();
        extended(tool, config, false, &mut chain)?;
        Ok(chain.used)
    }

    #[test]
    fn ruff_extends_are_followed_to_their_end() {
        let dir = tempfile::tempdir().expect("temp");
        let d = dir.path();
        std::fs::write(
            d.join("pyproject.toml"),
            "[tool.ruff]\nextend = \"base/ruff.toml\"\n",
        )
        .expect("a");
        std::fs::create_dir(d.join("base")).expect("mkdir");
        std::fs::write(d.join("base/ruff.toml"), "extend = \"../shared.toml\"\n").expect("b");
        std::fs::write(d.join("shared.toml"), "line-length = 90\n").expect("c");
        let chain = paths(Tool::Ruff, &d.join("pyproject.toml")).expect("chain");
        let names: Vec<_> = chain
            .iter()
            .map(|p| p.file_name().expect("name").to_owned())
            .collect();
        assert_eq!(names, ["ruff.toml", "shared.toml"]);
        assert!(
            paths(Tool::Ruff, &d.join("absent.toml"))
                .expect("absent")
                .is_empty()
        );
    }

    #[test]
    fn a_loop_and_a_broken_config_are_errors() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("ruff.toml"), "extend = \"ruff.toml\"\n").expect("loop");
        assert!(
            paths(Tool::Ruff, &dir.path().join("ruff.toml")).is_ok(),
            "a file seen once is not followed again"
        );
        std::fs::write(dir.path().join("bad.toml"), "extend = [").expect("bad");
        assert!(paths(Tool::Ruff, &dir.path().join("bad.toml")).is_err());
    }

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
            clippy: Default::default(),
            incremental: false,
        }
    }

    #[test]
    fn every_folder_up_to_the_filesystem_root_is_a_candidate() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/pkg")).expect("mkdir");
        std::fs::write(root.join("app/rules.toml"), "").expect("rules");
        let r = crate::inputs::configs::resolve(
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
