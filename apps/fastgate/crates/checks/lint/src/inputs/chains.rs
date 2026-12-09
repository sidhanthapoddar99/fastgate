//! Native config inheritance, followed for input-change checks.

use fastgate_workspace::check::Tool;
use std::path::{Component, Path, PathBuf};

/// The longest config file read; a longer one is not a config.
const MAX_CONFIG: usize = 4 * 1024 * 1024;

/// How many configs one chain may hold before it is taken for a loop.
const MAX_CHAIN: usize = 32;

#[derive(Default)]
pub(super) struct Chain {
    pub(super) used: Vec<PathBuf>,
    pub(super) missing: Vec<PathBuf>,
}

/// Collects the inherited configs and absent preferred spellings that affect resolution.
pub fn extended(
    tool: Tool,
    config: &Path,
    explicit: bool,
    chain: &mut Chain,
) -> Result<(), String> {
    if !((tool == Tool::Ruff && config.extension().is_some_and(|e| e == "toml"))
        || (matches!(tool, Tool::Oxlint | Tool::Tsc) && is_json(config))
        || (tool == Tool::Tsc && explicit))
    {
        return Ok(());
    }
    let mut queue = vec![config.to_path_buf()];
    while let Some(path) = queue.pop() {
        if chain.used.len() + chain.missing.len() > MAX_CHAIN {
            return Err(format!("more than {MAX_CHAIN} configs extend each other"));
        }
        let Some(text) = read(&path)? else {
            if path == config && !explicit {
                continue;
            }
            return Err("an inherited config is missing".into());
        };
        let next = match tool {
            Tool::Ruff => ruff(&path, &text)?,
            Tool::Oxlint if is_json(&path) => oxlint(&path, &text)?,
            Tool::Tsc => tsc(&path, &text, &mut chain.missing)?,
            _ => Vec::new(),
        };
        for p in next {
            if !chain.used.contains(&p) {
                chain.used.push(p.clone());
                queue.push(p);
            }
        }
    }
    Ok(())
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
    match fastgate_base::fs::regular::read(path, MAX_CONFIG) {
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
fn oxlint(path: &Path, text: &str) -> Result<Vec<PathBuf>, String> {
    let value =
        jsonc_parser::parse_to_value(text, &Default::default()).map_err(|e| e.to_string())?;
    let Some(jsonc_parser::JsonValue::Object(doc)) = value else {
        return Err("the config is not an object".to_owned());
    };
    Ok(doc
        .get_array("extends")
        .into_iter()
        .flat_map(strings)
        .map(|to| beside(path, &to))
        .collect())
}

fn tsc(path: &Path, text: &str, missing: &mut Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    use jsonc_parser::JsonValue;
    let doc = jsonc_parser::parse_to_value(text, &Default::default())
        .map_err(|_| "invalid TypeScript config")?;
    let Some(JsonValue::Object(doc)) = doc else {
        return Err("invalid TypeScript config".into());
    };
    let out = match doc.get("extends") {
        Some(JsonValue::String(s)) => vec![s.to_string()],
        Some(JsonValue::Array(values)) if strings(values).len() == values.len() => strings(values),
        Some(_) => return Err("invalid TypeScript extends".into()),
        None => Vec::new(),
    };
    let out: Vec<_> = out
        .into_iter()
        .map(|name| name.replace('\\', "/"))
        .collect();
    if out
        .iter()
        .any(|name| !(name.starts_with("./") || name.starts_with("../") || name.starts_with('/')))
    {
        return Err("a package-form TypeScript extends could not be verified".into());
    }
    out.iter()
        .map(|name| typescript_path(path, name, missing))
        .collect()
}

/// Whether a project with this config checks this JS file, or does not govern it.
pub(super) fn check_js(path: &Path, source: &Path) -> Result<Option<bool>, String> {
    let mut remaining = MAX_CHAIN;
    let config = JsProject::read(path, &mut remaining)?;
    config
        .includes(path, source)
        .map(|includes| includes.then_some(config.check_js.unwrap_or(false)))
}

#[derive(Default)]
struct JsProject {
    check_js: Option<bool>,
    files: Option<JsPatterns>,
    include: Option<JsPatterns>,
    exclude: Option<JsPatterns>,
}

impl JsProject {
    fn read(path: &Path, remaining: &mut usize) -> Result<Self, String> {
        use jsonc_parser::JsonValue;
        if *remaining == 0 {
            return Err("the TypeScript config chain does not terminate".into());
        }
        *remaining -= 1;
        let text = read(path)?.ok_or("the TypeScript config is missing")?;
        let doc = jsonc_parser::parse_to_value(&text, &Default::default())
            .map_err(|_| "invalid TypeScript config")?;
        let Some(JsonValue::Object(doc)) = doc else {
            return Err("invalid TypeScript config".into());
        };
        let check_js = match doc
            .get_object("compilerOptions")
            .and_then(|opts| opts.get("checkJs"))
        {
            Some(JsonValue::Boolean(value)) => Some(*value),
            Some(_) => return Err("TypeScript checkJs must be a boolean".into()),
            None => None,
        };
        let patterns = |key| match doc.get(key) {
            Some(JsonValue::Array(values)) if strings(values).len() == values.len() => {
                Ok(Some(JsPatterns {
                    folder: path.parent().expect("config parent").to_path_buf(),
                    values: strings(values),
                }))
            }
            None => Ok(None),
            _ => Err(format!("invalid TypeScript {key}")),
        };
        let mut project = Self {
            check_js,
            files: patterns("files")?,
            include: patterns("include")?,
            exclude: patterns("exclude")?,
        };
        for parent in tsc(path, &text, &mut Vec::new())?.into_iter().rev() {
            let inherited = Self::read(&parent, remaining)?;
            project.check_js = project.check_js.or(inherited.check_js);
            project.files = project.files.or(inherited.files);
            project.include = project.include.or(inherited.include);
            project.exclude = project.exclude.or(inherited.exclude);
        }
        Ok(project)
    }

    fn includes(&self, path: &Path, source: &Path) -> Result<bool, String> {
        if self.files.as_ref().is_some_and(|files| {
            files.values.iter().any(|file| {
                crate::finding::lexical(&files.folder.join(file.replace('\\', "/"))) == source
            })
        }) {
            return Ok(true);
        }
        let included = match &self.include {
            Some(include) => include.matches(source)?,
            None => {
                self.files.is_none()
                    && path
                        .parent()
                        .is_some_and(|parent| source.starts_with(parent))
            }
        };
        if !included {
            return Ok(false);
        }
        self.exclude.as_ref().map_or(Ok(true), |exclude| {
            exclude.matches(source).map(|excluded| !excluded)
        })
    }
}

struct JsPatterns {
    folder: PathBuf,
    values: Vec<String>,
}

impl JsPatterns {
    fn matches(&self, source: &Path) -> Result<bool, String> {
        for value in &self.values {
            let path = crate::finding::lexical(&self.folder.join(value.replace('\\', "/")));
            let pattern = path.to_str().ok_or("non-UTF-8 TypeScript project path")?;
            let has_wildcards = pattern.contains(['*', '?']);
            if has_wildcards {
                let mut escaped = String::new();
                for letter in pattern.chars() {
                    if matches!(letter, '[' | ']' | '{' | '}') {
                        escaped.push('\\');
                    }
                    escaped.push(letter);
                }
                let matched = globset::GlobBuilder::new(&escaped)
                    .literal_separator(true)
                    .build()
                    .map_err(|error| format!("invalid TypeScript project pattern: {error}"))?
                    .compile_matcher()
                    .is_match(source);
                if matched {
                    return Ok(true);
                }
            } else if source.starts_with(path) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn typescript_path(
    config: &Path,
    name: &str,
    missing: &mut Vec<PathBuf>,
) -> Result<PathBuf, String> {
    // A leading run of parent steps walks out of the known config folder. A parent step after
    // another name would erase an unverified hop, so refuse that spelling.
    let components = Path::new(name).components();
    let mut within =
        components.skip_while(|part| matches!(part, Component::CurDir | Component::ParentDir));
    if within.any(|part| part == Component::ParentDir) {
        return Err("TypeScript extends has a parent step after a named component".into());
    }
    let path = beside(config, name);
    let absolute = path
        .strip_prefix("/")
        .map_err(|_| "TypeScript config path is not absolute")?;
    match fastgate_base::fs::inspect::metadata(Path::new("/"), absolute) {
        Ok(Some(meta)) if meta.is_file() => Ok(path),
        Ok(None) if !path.as_os_str().as_encoded_bytes().ends_with(b".json") => {
            if !missing.contains(&path) {
                missing.push(path.clone());
            }
            let mut suffix = path.into_os_string();
            suffix.push(".json");
            Ok(PathBuf::from(suffix))
        }
        Ok(None) => Ok(path),
        _ => Err("a TypeScript extends candidate is not verifiably regular or absent".into()),
    }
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
    let path = config.parent().unwrap_or(Path::new("/")).join(to);
    if path
        .components()
        .any(|p| p == std::path::Component::ParentDir)
    {
        return crate::finding::lexical(&path);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn typescript_uses_the_literal_then_the_full_stem_with_json_appended() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("tsconfig.json");
        for stem in ["base", "base.shared"] {
            let preferred = root.join(stem);
            let fallback = root.join(format!("{stem}.json"));
            std::fs::write(&project, format!(r#"{{"extends":"./{stem}"}}"#)).unwrap();
            std::fs::write(&preferred, "{}").unwrap();
            std::fs::write(&fallback, "{}").unwrap();
            let mut chain = Chain::default();
            extended(Tool::Tsc, &project, true, &mut chain).unwrap();
            assert_eq!(chain.used, std::slice::from_ref(&preferred));
            assert!(chain.missing.is_empty());
            std::fs::remove_file(&preferred).unwrap();
            let mut chain = Chain::default();
            extended(Tool::Tsc, &project, true, &mut chain).unwrap();
            assert_eq!(chain.used, [fallback]);
            assert_eq!(chain.missing, [preferred]);
        }
    }

    #[test]
    fn oxlint_jsonc_can_extend_another_config() {
        let dir = tempfile::tempdir().expect("temp");
        let c = dir.path().join(".oxlintrc.json");
        std::fs::write(&c, "{ // a comment\n \"extends\": [\"./base.json\"] }").expect("c");
        std::fs::write(dir.path().join("base.json"), "{}").expect("base");
        assert_eq!(
            paths(Tool::Oxlint, &c).expect("chain"),
            [dir.path().join("./base.json")]
        );
    }
}
