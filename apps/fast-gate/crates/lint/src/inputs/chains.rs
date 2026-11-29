//! What one config file pulls in: the files it extends, followed to their end, and whether it turns
//! on a part of the tool that reads files no listing names. Ruff's `extend` and oxlint's `extends`
//! are followed; oxlint's import plugin, its JavaScript plugins and its type-aware rules resolve
//! modules through installed packages, so they keep the run uncached.

use crate::tool::Tool;
use std::path::{Path, PathBuf};

/// The longest config file read; a longer one is not a config.
const MAX_CONFIG: usize = 4 * 1024 * 1024;

/// How many configs one chain may hold before it is taken for a loop.
const MAX_CHAIN: usize = 32;

/// What a config pulls in.
#[derive(Debug, Default)]
pub struct Chain {
    pub files: Vec<PathBuf>,
    pub uncached: Option<String>,
}

/// The chain from `config`, which may not exist. `Err` when a config in it cannot be read.
pub fn extended(tool: Tool, config: &Path) -> Result<Chain, String> {
    let mut chain = Chain::default();
    let mut queue = vec![config.to_path_buf()];
    while let Some(path) = queue.pop() {
        if chain.files.len() > MAX_CHAIN {
            return Err(format!("more than {MAX_CHAIN} configs extend each other"));
        }
        let Some(text) = read(&path)? else { continue };
        let next = match tool {
            Tool::Ruff => ruff(&path, &text)?,
            Tool::Oxlint if is_json(&path) => oxlint(&path, &text, &mut chain.uncached)?,
            _ => Vec::new(),
        };
        for p in next {
            if !chain.files.contains(&p) {
                chain.files.push(p.clone());
                queue.push(p);
            }
        }
    }
    Ok(chain)
}

/// Why the project's arguments keep the run uncached, if they do.
pub fn uncached_arguments(tool: Tool, args: &[String]) -> Option<String> {
    let reach = [
        "--import-plugin",
        "--type-aware",
        "--tsconfig",
        "--js-plugins",
    ];
    let hit = args
        .iter()
        .find(|a| tool == Tool::Oxlint && reach.contains(&a.split('=').next().unwrap_or(a)))?;
    Some(format!(
        "`{hit}` makes oxlint resolve modules through installed packages"
    ))
}

/// An oxlint config: any JSON file but a package manifest, since `extends` may name any of them.
fn is_json(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name != "package.json" && (name.ends_with(".json") || name.ends_with(".jsonc"))
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match fast_gate_home::regular::read(path, MAX_CONFIG) {
        Ok(Some(bytes)) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "not UTF-8".to_owned()),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("{e:?}")),
    }
}

/// Ruff's `extend`, at the top of `ruff.toml` or under `[tool.ruff]` in `pyproject.toml`, relative
/// to the config's folder, with `~` for the home folder.
fn ruff(path: &Path, text: &str) -> Result<Vec<PathBuf>, String> {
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

/// oxlint's `extends`, each relative to the config's folder, and the parts that read other files.
fn oxlint(path: &Path, text: &str, uncached: &mut Option<String>) -> Result<Vec<PathBuf>, String> {
    let value =
        jsonc_parser::parse_to_value(text, &Default::default()).map_err(|e| e.to_string())?;
    let Some(jsonc_parser::JsonValue::Object(doc)) = value else {
        return Err("the config is not an object".to_owned());
    };
    let named = |key: &str| doc.get_array(key).map(|a| strings(a)).unwrap_or_default();
    let type_aware = doc.get_boolean("typeAware").unwrap_or(false)
        || doc
            .get_object("options")
            .and_then(|o| o.get_boolean("typeAware"))
            .unwrap_or(false);
    let reach = if named("plugins").iter().any(|p| p == "import") {
        Some("its import plugin")
    } else if doc.get("jsPlugins").is_some() {
        Some("its JavaScript plugins")
    } else {
        type_aware.then_some("its type-aware rules")
    };
    if let Some(what) = reach {
        let why = format!(
            "`{}` turns on {what}, which resolve modules through installed packages",
            path.display()
        );
        uncached.get_or_insert(why);
    }
    Ok(named("extends").iter().map(|to| beside(path, to)).collect())
}

fn strings(a: &jsonc_parser::JsonArray<'_>) -> Vec<String> {
    a.iter()
        .filter_map(|v| match v {
            jsonc_parser::JsonValue::String(s) => Some(s.to_string()),
            _ => None,
        })
        .collect()
}

/// `to` as a path from the folder of `config`.
fn beside(config: &Path, to: &str) -> PathBuf {
    if let (Some(rest), Some(home)) = (to.strip_prefix("~/"), std::env::var_os("HOME")) {
        return PathBuf::from(home).join(rest);
    }
    config.parent().unwrap_or(Path::new("/")).join(to)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let chain = extended(Tool::Ruff, &d.join("pyproject.toml")).expect("chain");
        let names: Vec<_> = chain
            .files
            .iter()
            .map(|p| p.file_name().expect("name").to_owned())
            .collect();
        assert_eq!(names, ["ruff.toml", "shared.toml"]);
        assert!(
            extended(Tool::Ruff, &d.join("absent.toml"))
                .expect("absent")
                .files
                .is_empty()
        );
    }

    #[test]
    fn a_loop_and_a_broken_config_are_errors() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("ruff.toml"), "extend = \"ruff.toml\"\n").expect("loop");
        assert!(
            extended(Tool::Ruff, &dir.path().join("ruff.toml")).is_ok(),
            "a file seen once is not followed again"
        );
        std::fs::write(dir.path().join("bad.toml"), "extend = [").expect("bad");
        assert!(extended(Tool::Ruff, &dir.path().join("bad.toml")).is_err());
    }

    #[test]
    fn oxlints_import_plugin_and_type_aware_rules_keep_a_run_uncached() {
        let dir = tempfile::tempdir().expect("temp");
        let c = dir.path().join(".oxlintrc.json");
        std::fs::write(
            &c,
            "{ // a comment\n \"plugins\": [\"import\"], \"extends\": [\"./base.json\"] }",
        )
        .expect("c");
        let chain = extended(Tool::Oxlint, &c).expect("chain");
        assert!(chain.uncached.is_some());
        assert_eq!(chain.files, [dir.path().join("./base.json")]);
        std::fs::write(&c, "{ \"options\": { \"typeAware\": true } }").expect("c");
        assert!(
            extended(Tool::Oxlint, &c)
                .expect("chain")
                .uncached
                .is_some()
        );
        std::fs::write(&c, "{ \"rules\": {} }").expect("c");
        assert!(
            extended(Tool::Oxlint, &c)
                .expect("chain")
                .uncached
                .is_none()
        );
        assert!(uncached_arguments(Tool::Oxlint, &["--import-plugin".into()]).is_some());
    }
}
