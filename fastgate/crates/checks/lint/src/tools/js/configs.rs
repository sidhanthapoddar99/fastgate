//! The config files tsc, oxlint and oxfmt read: the names each looks for, the files their options
//! name, oxlint's and TypeScript's `extends`, and the TypeScript project that decides whether a
//! JavaScript file is checked.

use crate::inputs::configs::shown;
use crate::inputs::snapshot::Snapshot;
use crate::tools::chains::{self, beside, strings};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The config files each tool looks for in a folder.
pub(crate) fn names(tool: Tool) -> Option<&'static [&'static str]> {
    Some(match tool {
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
        // TypeScript takes one `tsconfig.json`, which `tool_configs` finds.
        Tool::Tsc => &["package.json"],
        _ => return None,
    })
}

/// The configs a unit reads besides the ones in its folders: oxlint's suppressions file, and for a
/// TypeScript unit that names no project the `tsconfig.json` that tsc finds. It takes the nearest
/// one from its working folder up, so each nearer place counts too. One anywhere else is not read.
pub(crate) fn tool_configs(unit: &Unit, root: &Path) -> Vec<PathBuf> {
    let cwd = unit.cwd(root);
    match unit.tool {
        Tool::Oxlint => vec![cwd.join("oxlint-suppressions.json")],
        Tool::Tsc if unit.project_file.is_none() => {
            let mut places = Vec::new();
            for dir in cwd.ancestors() {
                let place = dir.join("tsconfig.json");
                let there = place.symlink_metadata().is_ok();
                places.push(place);
                if there {
                    break;
                }
            }
            places
        }
        _ => Vec::new(),
    }
}

/// Whether the option names a config file.
pub(crate) fn file_option(tool: Tool, flag: &str) -> bool {
    matches!(tool, Tool::Oxlint | Tool::Oxfmt)
        && matches!(flag, "-c" | "--config" | "--ignore-path" | "--tsconfig")
}

/// The file names an option gives oxlint's walker as a custom ignore name in every directory.
pub(crate) fn ignore_names(
    tool: Tool,
    flag: &str,
    value: &str,
    dirs: &BTreeSet<PathBuf>,
) -> Vec<PathBuf> {
    if tool == Tool::Oxlint && flag == "--ignore-path" && Path::new(value).is_relative() {
        return dirs.iter().map(|dir| dir.join(value)).collect();
    }
    Vec::new()
}

/// Whether the tool follows `extends` from this config.
pub(crate) fn follows(tool: Tool, config: &Path, explicit: bool) -> bool {
    (matches!(tool, Tool::Oxlint | Tool::Tsc) && is_json(config)) || (tool == Tool::Tsc && explicit)
}

/// The configs this one extends, for a tool that follows them.
pub(crate) fn extends(
    tool: Tool,
    path: &Path,
    text: &str,
    missing: &mut Vec<PathBuf>,
) -> Option<Result<Vec<PathBuf>, String>> {
    match tool {
        Tool::Oxlint if is_json(path) => Some(oxlint_extends(path, text)),
        Tool::Tsc => Some(tsc_extends(path, text, missing)),
        _ => None,
    }
}

/// An oxlint config: any JSON file but a package manifest, since `extends` may name any of them.
fn is_json(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name != "package.json" && (name.ends_with(".json") || name.ends_with(".jsonc"))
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
            match check_js(config, &source)? {
                Some(true) => return Ok(true),
                Some(false) => scoped = true,
                None => {}
            }
        }
        for name in ["tsconfig.json", "jsconfig.json"] {
            let path = dir.join(name);
            if path.try_exists().map_err(|error| error.to_string())? {
                return Ok(check_js(&path, &source)?.unwrap_or(false));
            }
        }
        if scoped {
            return Ok(false);
        }
    }
    Ok(false)
}

/// The actual TypeScript project and its inherited configs within the observed watch.
pub(crate) fn typescript_project(
    unit: &Unit,
    root: &Path,
    before: &Snapshot,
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

/// The places outside their own folder that the configs of a project name, such as one in `paths` or
/// `include`. A file that appears there can change the program. The root folder stands for a place
/// that could not be told.
pub(crate) fn named_places(root: &Path, configs: &BTreeSet<String>) -> Vec<String> {
    let mut places = Vec::new();
    for config in configs.iter().map(|config| root.join(config)) {
        let text = chains::read(&config).ok().flatten().unwrap_or_default();
        let doc = jsonc_parser::parse_to_value(&text, &Default::default());
        let mut names = vec!["/".to_owned()];
        if let Ok(Some(doc)) = doc {
            names.clear();
            leading_out(doc, &mut names);
        }
        // `${configDir}` is the project's folder, and what lies below it is in the checkout.
        names.retain(|name| !name.starts_with("${configDir}") || name.contains(".."));
        places.extend(names.iter().map(|name| match name.contains("${") {
            true => "/".to_owned(),
            false => beside(&config, name).display().to_string(),
        }));
    }
    places
}

/// The strings of `value` that can name a path outside their config's folder.
fn leading_out(value: jsonc_parser::JsonValue<'_>, names: &mut Vec<String>) {
    use jsonc_parser::JsonValue;
    match value {
        JsonValue::String(name)
            if name.contains("..") || name.contains("${") || Path::new(&*name).is_absolute() =>
        {
            names.push(name.into_owned());
        }
        JsonValue::Object(fields) => {
            fields
                .into_iter()
                .for_each(|(_, value)| leading_out(value, names));
        }
        JsonValue::Array(values) => {
            values
                .into_iter()
                .for_each(|value| leading_out(value, names));
        }
        _ => {}
    }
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

/// oxlint's `extends`, each relative to the config's folder, and the parts that read other files.
fn oxlint_extends(path: &Path, text: &str) -> Result<Vec<PathBuf>, String> {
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

/// TypeScript's `extends`, each a relative or absolute path; a package name is refused.
fn tsc_extends(
    path: &Path,
    text: &str,
    missing: &mut Vec<PathBuf>,
) -> Result<Vec<PathBuf>, String> {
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
    if out.iter().any(|name| {
        !(name.starts_with("./")
            || name.starts_with("../")
            || name.starts_with('/')
            || Path::new(name).is_absolute())
    }) {
        return Err("a package-form TypeScript extends could not be verified".into());
    }
    out.iter()
        .map(|name| typescript_path(path, name, missing))
        .collect()
}

/// Whether a project with this config checks this JS file, or does not govern it.
fn check_js(path: &Path, source: &Path) -> Result<Option<bool>, String> {
    let mut remaining = chains::MAX_CHAIN;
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
        let text = chains::read(path)?.ok_or("the TypeScript config is missing")?;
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
        for parent in tsc_extends(path, &text, &mut Vec::new())?.into_iter().rev() {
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
                fastgate_diag::findings::finding::lexical(
                    &files.folder.join(file.replace('\\', "/")),
                ) == source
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
            let path = fastgate_diag::findings::finding::lexical(
                &self.folder.join(value.replace('\\', "/")),
            );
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
                let matched = fastgate_base::glob::path(&escaped)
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
    if !path.is_absolute() {
        return Err("TypeScript config path is not absolute".into());
    }
    match fastgate_base::fs::inspect::absolute(&path) {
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
