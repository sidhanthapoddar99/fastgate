//! Why each target of a run's report ran though an earlier pass could have answered for it, as the
//! report's `cache` says.

use super::{rows, targets};
use fastgate_analytics::commands::WhyRan;
use fastgate_run::verdict_cache::{NO_MATCH, NONE_HERE};
use serde_json::Value;

/// The longest reason that is kept.
const LONGEST: usize = 160;

/// `None` when the report does not say, as when the run looked for no pass.
pub(super) fn of(target: &Value) -> Option<WhyRan> {
    match target["cache"].is_object() {
        true => said(&target["cache"]),
        false => of_parts(target),
    }
}

/// The reason of the parts that ran, each of which has a pass of its own.
fn of_parts(target: &Value) -> Option<WhyRan> {
    let ran = |part: &&Value| {
        targets::origin(part).is_none() && part["wall_ms"].as_f64().is_some_and(|ms| ms > 0.0)
    };
    let mut parts = rows(target, "parts")
        .filter(ran)
        .map(|part| said(&part["cache"]));
    let mut whole = parts.next()??;
    for part in parts {
        let part = part?;
        if part.why != whole.why {
            return Some(WhyRan::new(WhyRan::PARTS));
        }
        whole.changed.extend(part.changed);
        let folder = |name: &str| name.starts_with(WhyRan::PATH_FOLDER);
        if whole.name != part.name
            && [whole.name.as_deref(), part.name.as_deref()]
                .into_iter()
                .flatten()
                .any(folder)
        {
            whole.name = Some("PATH".into());
        } else {
            whole.name = whole.name.or(part.name);
        }
    }
    whole.changed.sort_unstable();
    whole.changed.dedup();
    Some(whole)
}

fn said(cache: &Value) -> Option<WhyRan> {
    match cache["state"].as_str()? {
        "fresh" => {}
        "sampled" => return Some(WhyRan::new(WhyRan::CHECKED)),
        _ => return None,
    }
    let why = cache["why"].as_str()?;
    let Some(miss) = why.strip_prefix(NO_MATCH) else {
        return Some(WhyRan {
            name: Some(reason(why)),
            ..WhyRan::new(WhyRan::REFUSED)
        });
    };
    let changed: Vec<String> = (cache["changed"].as_array().into_iter().flatten())
        .filter_map(|part| Some(part.as_str()?.to_owned()))
        .collect();
    let first = cache["compared_with"].is_string() || miss.contains(NONE_HERE);
    Some(WhyRan {
        why: match (first, changed.is_empty()) {
            (true, _) => WhyRan::FIRST,
            (false, true) => WhyRan::NO_PASS,
            (false, false) => WhyRan::CHANGED,
        }
        .to_owned(),
        name: name(cache, &changed),
        changed,
    })
}

/// The first name behind `changed`: a variable before a file, because the variables are compared
/// with the same run as the parts are, and the files that Git ignores with the last pass.
fn name(cache: &Value, changed: &[String]) -> Option<String> {
    let has = |part: &str| changed.iter().any(|changed| changed == part);
    if changed == ["environment"]
        && let Some(folder) = changed_folder(cache)
    {
        return Some(format!("{}{folder}", WhyRan::PATH_FOLDER));
    }
    let variable = &cache["changed_environment"][0];
    let file = &cache["changed_ignored"]["paths"][0]["path"];
    let variable = variable.as_str().filter(|_| has("environment"));
    let file = file.as_str().filter(|_| has("files"));
    variable.or(file).map(str::to_owned)
}

/// A single folder coming or going. A different order alone says nothing about which to omit.
fn changed_folder(cache: &Value) -> Option<&str> {
    let [variable] = cache["changed_environment"].as_array()?.as_slice() else {
        return None;
    };
    let folders = cache["changed_search_path"].as_object()?;
    if variable != "PATH" || folders.len() != 1 {
        return None;
    }
    let entries = folders.get("added").or_else(|| folders.get("removed"))?;
    let [folder] = entries.as_array()?.as_slice() else {
        return None;
    };
    let folder = folder.as_str()?;
    (std::path::Path::new(folder).is_absolute() && !folder.contains(char::is_control))
        .then_some(folder)
}

/// The first sentence, which says why no pass counted. Those after it tell what became of this run.
fn reason(why: &str) -> String {
    let line = why.lines().next().unwrap_or_default();
    let first = line.split(". ").next().unwrap_or_default();
    match first.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &first[..end]),
        None => first.to_owned(),
    }
}
