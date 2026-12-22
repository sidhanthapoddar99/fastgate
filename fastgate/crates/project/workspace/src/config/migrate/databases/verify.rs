//! Proves a conversion before anyone sees it: each YAML file reads back as the commands it was made
//! from, every comment is still somewhere, and the TOML files differ in nothing but the databases.

use super::super::layout::{New, Old};
use super::super::scan::extract_comments;
use super::recipe::{Copies, IDENTITY, Recipe, Step};
use crate::config::tree::{toml_doc, yaml_doc};
use serde_json::{Value as Json, json};
use std::path::Path;

pub(super) fn same(old: &[Old], new: &[New], recipes: &[(String, Recipe)]) -> Result<(), String> {
    let text = |path: &Path| {
        let changed = new.iter().find(|file| file.path == path);
        changed.and_then(|file| file.text.as_deref())
    };
    for (name, recipe) in recipes {
        let path = Path::new(".fastgate/resources").join(format!("{name}.yaml"));
        let read = yaml_doc::parse(text(&path).unwrap_or_default(), &path);
        let read = read.map_err(|why| format!("{}: {why}", path.display()))?;
        if read.to_json() != values(recipe) {
            return Err(format!(
                "{} would not read back as it was made",
                path.display()
            ));
        }
    }
    let every: String = new.iter().filter_map(|file| file.text.as_deref()).collect();
    for file in old {
        let after = text(&file.path).unwrap_or(&file.text);
        for (_, comment) in extract_comments(&file.text) {
            if !after.contains(comment.trim_end()) && !every.contains(comment.trim_end()) {
                return Err(format!(
                    "{}: the comment `{comment}` would be lost",
                    file.path.display()
                ));
            }
        }
        let (mut before, mut now) = (json(&file.text, &file.path)?, json(after, &file.path)?);
        without_databases(&mut before);
        without_databases(&mut now);
        if before != now {
            return Err(format!(
                "{} would set something else too",
                file.path.display()
            ));
        }
    }
    Ok(())
}

fn json(text: &str, path: &Path) -> Result<Json, String> {
    let tree = toml_doc::parse(text, path).map_err(|_| format!("{} is no TOML", path.display()))?;
    Ok(tree.to_json())
}

/// Leaves what a file sets apart from what this conversion is about.
fn without_databases(all: &mut Json) {
    if let Some(all) = all.as_object_mut() {
        all.remove("database");
    }
    for target in all["target"]
        .as_object_mut()
        .into_iter()
        .flat_map(|all| all.values_mut())
    {
        for key in ["database", "worker-urls-env", "resources"] {
            target.as_object_mut().map(|target| target.remove(key));
        }
    }
    let general = all.get_mut("general").and_then(Json::as_object_mut);
    if general.is_some_and(|general| {
        general.remove("min-version");
        general.is_empty()
    }) {
        all.as_object_mut().map(|all| all.remove("general"));
    }
}

fn values(recipe: &Recipe) -> Json {
    let mut out = json!({ "inputs": recipe.inputs.1, "identity": step(&recipe.identity) });
    if let Some(memory) = &recipe.memory {
        out["memory"] = json!(memory);
    }
    let phases = [
        ("prepare", &recipe.prepare),
        ("release", &recipe.release),
        ("start", &recipe.start),
        ("ready", &recipe.ready),
        ("stop", &recipe.stop),
    ];
    for (key, steps) in phases {
        if !steps.is_empty() {
            out[key] = steps.iter().map(step).collect();
        }
    }
    match recipe.copies {
        Some((_, Copies::AtMost(count))) => out["max-copies"] = json!(count),
        Some((_, Copies::Batch { max })) => out["copies"] = json!({ "min": 2, "max": max }),
        None => {}
    }
    out
}

fn step(step: &Step) -> Json {
    let doubled = |text: &String| match text.as_str() {
        IDENTITY => "{identity}".to_owned(),
        _ => text.replace('{', "{{").replace('}', "}}"),
    };
    let run: Vec<String> = step.run.iter().map(doubled).collect();
    let mut out = json!({ "run": run });
    if !step.env.is_empty() {
        let env = step
            .env
            .iter()
            .map(|(key, value)| (key.clone(), json!(doubled(value))));
        out["env"] = Json::Object(env.collect());
    }
    out
}
