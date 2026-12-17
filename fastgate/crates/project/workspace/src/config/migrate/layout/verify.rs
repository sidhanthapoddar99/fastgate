//! Proves a conversion before it is written: the new files set what the old ones set, and every
//! comment is still there. The old files are read again here from their texts, apart from the code
//! that moved them.

use super::moving::value;
use super::settings::{self, FILE_WORD, SETTINGS_WORD, Settings};
use super::{New, OLD_EXAMPLE, Old, Project, Role, paths};
use crate::config::load::{FASTIGNORE, boundary_file, pattern};
use crate::config::migrate::scan::extract_comments;
use crate::config::migrate::verify::without_empty_tables;
use crate::config::tree::toml_doc;
use serde_json::{Map, Value as Json, json};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn same(old: &[Old], new: &[New], project: &Project<'_>) -> Result<(), String> {
    comments_stay(old, new)?;
    let before = without_empty_tables(settled(old_values(old, project)?));
    let after = without_empty_tables(settled(new_values(old, new)?));
    match difference(&before, &after, "") {
        Some(at) => Err(format!("the new files would not set `{at}` as it is now")),
        None => Ok(()),
    }
}

/// The first key that the two set differently.
fn difference(a: &Json, b: &Json, at: &str) -> Option<String> {
    match (a, b) {
        (Json::Object(x), Json::Object(y)) => x.keys().chain(y.keys()).find_map(|key| {
            let below = |map: &Map<String, Json>| map.get(key).cloned().unwrap_or(Json::Null);
            let at = format!("{at}{}{key}", if at.is_empty() { "" } else { "." });
            difference(&below(x), &below(y), &at)
        }),
        _ => (a != b).then(|| at.to_owned()),
    }
}

fn read(text: &str, path: &Path) -> Result<Json, String> {
    let tree = toml_doc::parse(text, path).map_err(|_| format!("{} is no TOML", path.display()))?;
    Ok(tree.to_json())
}

/// Puts one file's values into the whole. Lists of tables join, as rules do.
fn merge(into: &mut Json, from: Json) {
    match (into, from) {
        (Json::Object(held), Json::Object(more)) => {
            for (key, value) in more {
                merge(held.entry(key).or_insert(Json::Null), value);
            }
        }
        (Json::Array(held), Json::Array(more)) => held.extend(more),
        (held, value) => *held = value,
    }
}

fn old_values(old: &[Old], project: &Project<'_>) -> Result<Json, String> {
    let (mut all, mut outside) = (json!({}), json!({}));
    let mut held = BTreeMap::new();
    for file in old {
        if file.role == Role::Settings {
            let name = file.path.parent().and_then(Path::file_name);
            let name = name.map(|name| name.to_string_lossy().into_owned());
            held.insert(name.unwrap_or_default(), Settings::read(&file.text)?);
            continue;
        }
        let values = read(&file.text, &file.path)?;
        let defines = file.role != Role::Targets && !values["target"].is_null();
        if defines {
            merge(&mut outside, json!({ "target": values["target"] }));
        }
        merge(&mut all, values);
    }
    for (name, boundary) in tables(&mut all, "boundary") {
        let empty = Settings::default();
        let held = held.get(name).unwrap_or(&empty);
        for (key, set) in boundary.as_object_mut().into_iter().flatten() {
            match set.as_str() {
                Some(FILE_WORD) => {
                    let lines = held.lists.get(key).map(|list| list.lines.as_slice());
                    let mut globs = Vec::new();
                    for line in lines.unwrap_or_default() {
                        globs.extend(paths::globs(&line.text, project.on_disk)?);
                    }
                    *set = json!(globs);
                }
                Some(SETTINGS_WORD) => {
                    let text = held.values.get(key).map_or("", |held| held.text.as_str());
                    let text = format!("v = {}", value(text));
                    *set = read(&text, Path::new("settings"))?["v"].clone();
                }
                _ => {}
            }
        }
    }
    for (name, target) in tables(&mut all, "target") {
        if outside["target"][name].is_null() && target["selection"].is_null() {
            target["selection"] = json!("opt-in");
        }
    }
    let globs = all["ignore"].as_array().cloned().unwrap_or_default();
    let mut lines = Vec::new();
    for glob in globs.iter().filter_map(Json::as_str) {
        lines.extend(paths::lines(glob)?);
    }
    all["ignore"] = ignored(&lines.join("\n"))?;
    Ok(all)
}

fn tables<'a>(all: &'a mut Json, kind: &str) -> impl Iterator<Item = (&'a String, &'a mut Json)> {
    let tables = all.get_mut(kind).and_then(Json::as_object_mut);
    tables.into_iter().flatten()
}

fn ignored(text: &str) -> Result<Json, String> {
    let mut all = Vec::new();
    for line in text.lines() {
        all.extend(pattern::globs(line)?.unwrap_or_default());
    }
    Ok(json!(all))
}

fn new_values(old: &[Old], new: &[New]) -> Result<Json, String> {
    let mut all = json!({});
    for file in old.iter().filter(|file| file.role != Role::Settings) {
        let text = match new.iter().find(|new| new.path == file.path) {
            Some(new) => new.text.as_deref(),
            None => Some(file.text.as_str()),
        };
        if let Some(text) = text {
            merge(&mut all, read(text, &file.path)?);
        }
    }
    all["ignore"] = json!([]);
    for file in new {
        let Some(text) = &file.text else {
            continue;
        };
        if file.path == Path::new(FASTIGNORE) {
            all["ignore"] = ignored(text)?;
        }
        let Some(name) = boundary_file::name_of(&file.path) else {
            continue;
        };
        let mut boundary = read(text, &file.path)?;
        let fields = boundary.as_object_mut();
        let mut targets = fields.and_then(|all| all.remove("target"));
        let targets = targets.as_mut().and_then(Json::as_object_mut);
        for (target, values) in targets.into_iter().flatten() {
            values["boundary"] = json!(name);
            merge(&mut all["target"][target], values.take());
        }
        merge(&mut all["boundary"][name], boundary);
    }
    Ok(all)
}

/// The values without those the conversion changes on purpose: where the parts are, which fastgate
/// reads them, and a target's `default`, which is what a target without the key has.
fn settled(mut all: Json) -> Json {
    if let Some(general) = all.get_mut("general").and_then(Json::as_object_mut) {
        general.remove("include");
        general.remove("min-version");
    }
    let inherits = !all["boundaries"]["selection"].is_null();
    let selects = all["boundary"].clone();
    for (_, target) in tables(&mut all, "target") {
        let boundary = target["boundary"].as_str().unwrap_or_default();
        let inherits = inherits || !selects[boundary]["selection"].is_null();
        if !inherits && target["selection"] == "default" {
            target["selection"] = Json::Null;
        }
        if target["selection"].is_null()
            && let Some(target) = target.as_object_mut()
        {
            target.remove("selection");
        }
    }
    all
}

/// Every comment of the old files is in a new one, apart from the texts fastgate wrote itself.
fn comments_stay(old: &[Old], new: &[New]) -> Result<(), String> {
    let mut left: BTreeMap<String, usize> = BTreeMap::new();
    let unchanged = old
        .iter()
        .filter(|old| new.iter().all(|new| new.path != old.path));
    let unchanged = unchanged.map(|old| (old.role, old.text.as_str()));
    let role = |new: &New| match new.path == Path::new(FASTIGNORE) {
        true => Role::Settings,
        false => Role::Include,
    };
    let changed = new
        .iter()
        .filter_map(|new| Some((role(new), new.text.as_deref()?)));
    for (role, text) in changed.chain(unchanged) {
        for comment in comments(role, text) {
            *left.entry(comment).or_default() += 1;
        }
    }
    for file in old.iter().filter(|file| file.text != OLD_EXAMPLE) {
        for comment in comments(file.role, &file.text) {
            match left.get_mut(&comment).filter(|count| **count > 0) {
                Some(count) => *count -= 1,
                None => {
                    let shown = file.path.display();
                    return Err(format!("{shown}: the comment `{comment}` would be lost"));
                }
            }
        }
    }
    Ok(())
}

fn comments(role: Role, text: &str) -> Vec<String> {
    if role == Role::Settings {
        let lines = settings::without_header(text).lines().map(str::trim_end);
        let lines = lines.filter(|line| line.starts_with('#'));
        return lines.map(str::to_owned).collect();
    }
    let comments = extract_comments(text).into_iter();
    comments
        .map(|(_, text)| text.trim_end().to_owned())
        .collect()
}
