//! `config schema` and `config explain`, which read the JSON Schemas the config types generate.

use super::cache;
use super::load_options;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_workspace::config::explain::{Explanation, explain};
use fastgate_workspace::config::load;
use fastgate_workspace::config::show::effective;
use serde_json::Value;

pub(super) fn schema(m: &ArgMatches) -> Outcome {
    let schema = if m.get_flag("global") {
        fastgate_workspace::config::schema::global()
    } else if m.get_flag("fragment") {
        fastgate_workspace::config::schema::fragment()
    } else {
        fastgate_workspace::config::schema::project()
    };
    Outcome::new()
        .text(format!("{}\n", pretty(&schema)))
        .field("schema", &schema)
}

pub(super) fn explain_key(m: &ArgMatches) -> Result<Outcome, Failure> {
    let key = m.get_one::<String>("key").map_or("", String::as_str);
    let e = explain(key)?;
    let mut text = explanation_text(&e);
    let (options, mut diagnostics) = load_options(m)?;
    let source = match load(&options) {
        Ok(loaded) => {
            diagnostics.extend(loaded.warnings.iter().cloned());
            if matches!(
                e.key.as_str(),
                "cache"
                    | "cache.exclude"
                    | "cache.default-excludes"
                    | "cache.git-ignore"
                    | "cache.include-ignored"
            ) {
                cache::write_exclusions(&mut text, &loaded.project.cache);
            }
            effective(&loaded)
                .into_iter()
                .find(|row| row.key == key)
                .map(|row| row.source)
        }
        Err(faults) if matches!(&options.find, fastgate_workspace::config::Find::File(_)) => {
            return Err(Failure(faults));
        }
        // The schema remains available when there is no valid project to describe.
        Err(_) => None,
    };
    if let Some(source) = &source {
        text.push_str(&format!("source: {source}\n"));
    }
    let mut out = Outcome::new().text(text).diagnostics(diagnostics);
    if let Some(source) = source {
        out = out.field("source", &source);
    }
    if let Ok(Value::Object(map)) = serde_json::to_value(&e) {
        for (k, v) in map {
            out = out.field(&k, v);
        }
    }
    Ok(out)
}

fn explanation_text(e: &Explanation) -> String {
    let mut out = format!("{}  ({})\n", e.key, e.files.join(", "));
    if !e.description.is_empty() {
        out.push_str(&format!("  {}\n", e.description.replace('\n', "\n  ")));
    }
    out.push_str(&format!("  type: {}\n", e.kind));
    for a in &e.allowed {
        match &a.description {
            Some(d) => out.push_str(&format!("    {}  {d}\n", a.value)),
            None => out.push_str(&format!("    {}\n", a.value)),
        }
    }
    if let Some(p) = &e.pattern {
        out.push_str(&format!("  pattern: {p}\n"));
    }
    if let Some(d) = &e.default {
        out.push_str(&format!("  default: {d}\n"));
    }
    if !e.keys.is_empty() {
        out.push_str(&format!("  keys: {}\n", e.keys.join(", ")));
    }
    if let (Some(env), Some(flag)) = (e.env, e.flag) {
        out.push_str(&format!("  set by: {env}, {flag}\n"));
    }
    out
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
