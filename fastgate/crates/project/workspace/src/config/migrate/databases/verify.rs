//! Proves a conversion before anyone sees it: each YAML file reads back as the commands it was made
//! from, every comment is still somewhere, and the TOML files differ in nothing but the databases.

use super::super::layout::{New, Old};
use super::super::scan::extract_comments;
use super::bind::numprocesses;
use super::recipe::{IDENTITY, Recipe, Step};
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
        let started = without_workers(&before, &mut now);
        without_databases(&mut before);
        without_databases(&mut now);
        if started.is_none() || before != now {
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

/// Takes the worker count that each target with a pool got back out of `now`. `None` when it is not
/// exactly the one argument and the one thread for the runner.
fn without_workers(before: &Json, now: &mut Json) -> Option<()> {
    let targets = before.get("target").and_then(Json::as_object);
    for (name, old) in targets.into_iter().flatten() {
        if old.get("worker-urls-env").is_none() {
            continue;
        }
        let new = now["target"][name].as_object_mut()?;
        let threads = u32::try_from(new.remove("threads")?.as_u64()?).ok()?;
        if let Some(own) = old.get("threads") {
            new.insert("threads".into(), own.clone());
        }
        let args = new.get_mut("args")?.as_array_mut()?;
        if args.pop()?.as_str()? != numprocesses(threads.checked_sub(1)?) {
            return None;
        }
        if args.is_empty() && old.get("args").is_none() {
            new.remove("args");
        }
    }
    Some(())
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
    if let Some((_, key, count)) = &recipe.copies {
        out[*key] = json!(count);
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
