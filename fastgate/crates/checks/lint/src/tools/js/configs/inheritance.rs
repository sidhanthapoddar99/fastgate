//! TypeScript inheritance by path or package name. Observe only the search candidates,
//! including missing files whose appearance could redirect the next lookup.

use crate::tools::chains::{self, Chain};
use fastgate_base::fs::inspect;
use serde::Deserialize;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

const UNRESOLVED: &str = "a package-form TypeScript extends could not be verified";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    name: Option<String>,
    tsconfig: Option<String>,
    exports: Option<Value>,
    types_versions: Option<serde::de::IgnoredAny>,
}

/// Resolve a config's parents in declaration order. Both the watch and JS
/// membership need the same TypeScript search order.
pub(super) fn read(
    path: &Path,
    text: &str,
    chain: &mut chains::Chain,
) -> Result<Vec<PathBuf>, String> {
    let doc = jsonc_parser::parse_to_value(text, &Default::default())
        .map_err(|_| "invalid TypeScript config")?;
    let Some(jsonc_parser::JsonValue::Object(doc)) = doc else {
        return Err("invalid TypeScript config".into());
    };
    parents(path, doc.get("extends"), chain)
}

pub(super) fn parents(
    path: &Path,
    extends: Option<&jsonc_parser::JsonValue<'_>>,
    chain: &mut chains::Chain,
) -> Result<Vec<PathBuf>, String> {
    use jsonc_parser::JsonValue;
    let mut resolve = |value: &JsonValue<'_>| {
        let JsonValue::String(name) = value else {
            return Err("invalid TypeScript extends".into());
        };
        let name = name.replace('\\', "/");
        if name.starts_with("./") || name.starts_with("../") || Path::new(&name).is_absolute() {
            typescript_path(path, &name, &mut chain.missing)
        } else {
            package(path, &name, chain)
        }
    };
    match extends {
        Some(JsonValue::Array(values)) if values.len() <= chains::MAX_CHAIN => {
            values.iter().map(resolve).collect()
        }
        Some(value) => Ok(vec![resolve(value)?]),
        None => Ok(Vec::new()),
    }
}

fn typescript_path(
    config: &Path,
    name: &str,
    missing: &mut Vec<PathBuf>,
) -> Result<PathBuf, String> {
    if super::unverified_parent(Path::new(name)) {
        return Err("TypeScript extends has a parent step after a named component".into());
    }
    let path = chains::beside(config, name);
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

fn specifier(name: &str) -> Result<(&str, &str), String> {
    if name.starts_with(['#', '.'])
        || name.contains([':', '%', '*', '\0'])
        || name
            .split('/')
            .any(|part| matches!(part, "" | "." | ".." | "node_modules"))
    {
        return Err(UNRESOLVED.into());
    }
    let scoped = name.starts_with('@');
    if scoped && !name.contains('/') {
        return Err(UNRESOLVED.into());
    }
    let (package, subpath) = match name.match_indices('/').nth(usize::from(scoped)) {
        Some((at, _)) => (&name[..at], &name[at + 1..]),
        None => (name, ""),
    };
    Ok((package, subpath))
}

fn package(config: &Path, name: &str, chain: &mut Chain) -> Result<PathBuf, String> {
    let (package, subpath) = specifier(name)?;
    let folder = config.parent().ok_or(UNRESOLVED)?;
    // A package's own exports take precedence over installed packages.
    for dir in folder
        .ancestors()
        .take_while(|dir| !dir.ends_with("node_modules"))
    {
        if let Some(scope) = manifest(dir, chain)? {
            if scope.name.as_deref() == Some(package)
                && let Some(exports) = scope.exports
            {
                return exported(dir, subpath, exports, chain);
            }
            break;
        }
    }
    for dir in folder.ancestors() {
        if dir.ends_with("node_modules") {
            continue;
        }
        let root = dir.join("node_modules").join(package);
        if let Some(path) = lookup(&root, subpath, chain)? {
            return Ok(path);
        }
    }
    Err(UNRESOLVED.into())
}

fn lookup(root: &Path, subpath: &str, chain: &mut Chain) -> Result<Option<PathBuf>, String> {
    let package = manifest(root, chain)?.unwrap_or_default();
    if let Some(exports) = package.exports {
        return exported(root, subpath, exports, chain).map(Some);
    }
    if package.types_versions.is_some() {
        return Err(UNRESOLVED.into());
    }
    let base = if subpath.is_empty() {
        root.to_owned()
    } else {
        root.join(subpath)
    };
    if let Some(path) = package_file(&base, chain)? {
        return Ok(Some(path));
    }
    let directory = if subpath.is_empty() {
        package
    } else {
        manifest(&base, chain)?.unwrap_or_default()
    };
    if let Some(target) = directory.tsconfig {
        return redirect(&base, &target, chain).map(Some);
    }
    candidate(base.join("tsconfig.json"), chain)
}

/// Config lookup substitutes JSON for a recognized suffix before trying
/// the literal specifier with .json appended.
fn package_file(base: &Path, chain: &mut Chain) -> Result<Option<PathBuf>, String> {
    let name = base
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(UNRESOLVED)?;
    let stem = [".d.ts", ".ts", ".js", ".json"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix));
    if let Some(stem) = stem
        && let Some(path) = candidate(base.with_file_name(format!("{stem}.json")), chain)?
    {
        return Ok(Some(path));
    }
    candidate(base.with_file_name(format!("{name}.json")), chain)
}

fn exported(
    root: &Path,
    subpath: &str,
    exports: Value,
    chain: &mut Chain,
) -> Result<PathBuf, String> {
    let target = match &exports {
        Value::String(value) if subpath.is_empty() => value,
        Value::Object(map) => {
            let key = if subpath.is_empty() {
                ".".into()
            } else {
                format!("./{subpath}")
            };
            map.get(&key).and_then(Value::as_str).ok_or(UNRESOLVED)?
        }
        _ => return Err(UNRESOLVED.into()),
    };
    redirect(root, target.strip_prefix("./").ok_or(UNRESOLVED)?, chain)
}

/// Only an exact JSON redirect can be used without evaluating other entry points.
fn redirect(root: &Path, name: &str, chain: &mut Chain) -> Result<PathBuf, String> {
    if !name.ends_with(".json")
        || name.contains(['\\', '%', '*', ':', '\0'])
        || Path::new(name)
            .components()
            .any(|part| !matches!(part, Component::CurDir | Component::Normal(_)))
    {
        return Err(UNRESOLVED.into());
    }
    candidate(root.join(name), chain)?.ok_or_else(|| UNRESOLVED.into())
}

fn manifest(root: &Path, chain: &mut Chain) -> Result<Option<Manifest>, String> {
    let Some(path) = candidate(root.join("package.json"), chain)? else {
        return Ok(None);
    };
    let text = chains::read(&path)?.ok_or(UNRESOLVED)?;
    let manifest: Manifest = serde_json::from_str(&text).map_err(|_| UNRESOLVED)?;
    chain.manifests.insert(path);
    Ok(Some(manifest))
}

fn candidate(path: PathBuf, chain: &mut Chain) -> Result<Option<PathBuf>, String> {
    if fastgate_base::forbidden(&path) {
        return Err(UNRESOLVED.into());
    }
    match inspect::absolute(&path) {
        Ok(Some(meta)) if meta.is_file() => Ok(Some(path)),
        Ok(None) => {
            chain.missing.push(path);
            Ok(None)
        }
        _ => Err(UNRESOLVED.into()),
    }
}
