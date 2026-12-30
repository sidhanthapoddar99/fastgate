//! One sorted Git inventory. Only a rule's input data needs a content read.

use super::Check;
use super::template::{Bindings, Pattern};
use fastgate_base::forbidden;
use fastgate_base::fs::{Beneath, file, inspect, io_fault, link, regular};
use fastgate_workspace::config::plain::yaml_values;
use fastgate_workspace::git::Repo;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Default)]
pub(super) struct Paths {
    pub(super) names: Vec<String>,
    pub(super) blocked: BTreeMap<String, String>,
}

pub(super) struct Data {
    root: Beneath,
    cache: HashMap<String, Result<Value, String>>,
}

pub(super) fn load(repo: &Repo) -> fastgate_diag::Result<(Paths, Data)> {
    let root = repo.top.join(&repo.prefix);
    let mut paths = Paths::default();
    for name in repo.file_candidates()? {
        let reason = match inspect::metadata(&root, Path::new(&name)) {
            Ok(None) => continue, // tracked deletion
            Ok(Some(m)) if file::is_link(&m) => link_gap(&root, &name),
            Ok(Some(m)) if m.is_file() => None,
            Ok(Some(m)) if m.is_dir() => Some("submodule or nested repository".into()),
            Ok(Some(_)) => Some("not a regular file".into()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = reason {
            paths.blocked.insert(name.clone(), why);
        }
        paths.names.push(name);
    }
    let data = Data {
        root: Beneath::open(&root).map_err(|e| io_fault(&root, "opened", &e))?,
        cache: HashMap::new(),
    };
    Ok((paths, data))
}

// Only classify the name. Content reads still refuse every link.
fn link_gap(root: &Path, name: &str) -> Option<String> {
    let target = link::within(root, &root.join(name), |p, _| !forbidden(p));
    let plain = target.is_some_and(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()));
    (!plain).then(|| "link without a regular file in the project".into())
}

impl Check<'_> {
    /// Name only obstacles on or above the paths this rule could check.
    pub(super) fn hidden(&mut self, pattern: &Pattern<'_>) {
        let paths = self.paths;
        for (path, why) in &paths.blocked {
            let Some(values) = pattern.gap(path, &Bindings::new()) else {
                continue;
            };
            if self.exempt(path, &values) || self.exempt(&format!("{path}/"), &values) {
                self.counts.excepted += 1;
            } else {
                self.unread(path, why, false);
            }
        }
    }
}

pub(super) fn under<'a>(names: &'a [String], prefix: &'a str) -> impl Iterator<Item = &'a str> {
    let start = names.partition_point(|name| name.as_str() < prefix);
    names[start..]
        .iter()
        .map(String::as_str)
        .take_while(move |name| name.starts_with(prefix))
}

impl Data {
    pub(super) fn get(&mut self, path: &str, check: &mut Check<'_>) -> Option<&Value> {
        self.cache
            .entry(path.to_owned())
            .or_insert_with(|| read(&self.root, Path::new(path)))
            .as_ref()
            .inspect_err(|why| check.unread(path, why, true))
            .ok()
    }
}

fn read(root: &Beneath, path: &Path) -> Result<Value, String> {
    if forbidden(path) {
        return Err("protected file name".into());
    }
    let file = root.open_regular(path).map_err(|e| e.to_string())?;
    let bytes = regular::read_from(file, 2 * 1024 * 1024).map_err(|error| match error {
        regular::Refused::TooLong => "file exceeds 2 MiB".to_owned(),
        regular::Refused::NotRegular(why) => why.to_owned(),
        regular::Refused::Failed(e) => e.to_string(),
    })?;
    let text = str::from_utf8(&bytes).map_err(|_| "expected UTF-8")?;
    match path.extension().and_then(|s| s.to_str()) {
        Some("json") => serde_json::from_str(text).map_err(|_| "invalid JSON".into()),
        Some("toml") => toml::from_str(text).map_err(|_| "invalid TOML".into()),
        Some("yaml" | "yml") => yaml_values(text).ok_or_else(|| "invalid YAML".into()),
        _ => Err("expected a JSON, TOML or YAML file".into()),
    }
}
