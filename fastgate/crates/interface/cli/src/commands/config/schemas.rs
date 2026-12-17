//! `config schema` and `config explain`, which read the JSON Schemas the config types generate.

use super::cache;
use super::load_options;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_workspace::config::build::join::Place;
use fastgate_workspace::config::explain::{Explanation, explain};
use fastgate_workspace::config::load;
use fastgate_workspace::config::show::effective;
use fastgate_workspace::config::view::explain_target::{TargetExplanation, explain_target};
use serde_json::Value;

pub(super) fn schema(m: &ArgMatches) -> Outcome {
    let schema = if m.get_flag("global") {
        fastgate_workspace::config::schema::global()
    } else if m.get_flag("fragment") {
        fastgate_workspace::config::schema::fragment()
    } else if m.get_flag("boundary") {
        fastgate_workspace::config::schema::boundary()
    } else {
        fastgate_workspace::config::schema::project()
    };
    Outcome::new()
        .text(format!("{}\n", pretty(&schema)))
        .field("schema", &schema)
}

pub(super) fn explain_key(m: &ArgMatches) -> Result<Outcome, Failure> {
    let first = m.get_one::<String>("first").map_or("", String::as_str);
    if let Some(key) = m.get_one::<String>("key").map(String::as_str) {
        return explain_for_target(m, first, key);
    }
    explain_schema_key(m, first)
}

fn explain_schema_key(m: &ArgMatches, key: &str) -> Result<Outcome, Failure> {
    let e = explain(key)?;
    let mut text = explanation_text(&e);
    let (options, mut diagnostics) = load_options(m)?;
    let effective = match load(&options) {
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
            effective(&loaded).into_iter().find(|row| row.key == e.key)
        }
        Err(faults) if matches!(&options.find, fastgate_workspace::config::Find::File(_)) => {
            return Err(Failure(faults));
        }
        // The schema remains available when there is no valid project to describe.
        Err(_) => None,
    };
    if let Some(row) = &effective {
        text.push_str(&format!("value: {}\nsource: {}\n", row.value, row.source));
    }
    let mut out = Outcome::new().text(text).diagnostics(diagnostics);
    if let Some(row) = effective {
        out = out.field("value", &row.value).field("source", &row.source);
    }
    Ok(add_json_fields(out, &e))
}

fn explain_for_target(m: &ArgMatches, target: &str, key: &str) -> Result<Outcome, Failure> {
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = match load(&options) {
        Ok(l) => l,
        Err(faults) => {
            diagnostics.extend(faults);
            return Err(Failure(diagnostics));
        }
    };
    diagnostics.extend(loaded.warnings.iter().cloned());
    let e = explain_target(&loaded, target, key)?;
    let text = target_explanation_text(&e);
    let out = Outcome::new().text(text).diagnostics(diagnostics);
    Ok(add_json_fields(out, &e))
}

fn add_json_fields(mut out: Outcome, value: &impl serde::Serialize) -> Outcome {
    if let Ok(Value::Object(map)) = serde_json::to_value(value) {
        for (k, v) in map {
            out = out.field(&k, v);
        }
    }
    out
}

fn target_explanation_text(e: &TargetExplanation) -> String {
    if !e.applies {
        let msg = e
            .not_applicable_reason
            .as_deref()
            .unwrap_or("setting does not apply to this target");
        return format!("{msg}\n");
    }
    let mut out = format!(
        "{} = {}   for target {}\n",
        e.key,
        show_value(e.value.as_ref()),
        e.target
    );
    if let Some(w) = &e.winner {
        out.push_str(&format_place_line("won", w));
        if matches!(
            e.key.as_str(),
            "rust.test.profile.debug" | "rust.test.profile.dependencies.debug"
        ) && w.source.as_deref() == Some("built-in")
        {
            out.push_str("  to use the project's own value: debug = \"project\"\n");
        }
    }
    for loser in &e.losers {
        out.push_str(&format_place_line("lost", &loser.place));
        out.push_str(&format!("        {}\n", loser.reason));
    }
    out.push_str(&format!(
        "  built-in: {}\n",
        show_value(e.built_in.as_ref())
    ));
    out.push_str(&format!(
        "  in the pass key: {}    in the build group: {}\n",
        yes_no(e.in_pass_key),
        yes_no(e.in_group_key),
    ));
    out
}

fn format_place_line(label: &str, place: &Place) -> String {
    let val = show_value(Some(&place.value));
    let loc = match (&place.file, place.line, place.column) {
        (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c}"),
        (Some(f), _, _) => f.clone(),
        _ => place.source.clone().unwrap_or_else(|| "built-in".into()),
    };
    match &place.table {
        Some(table) => format!("  {label:<5} {val:<9} {loc:<30} {table}\n"),
        None => format!("  {label:<5} {val:<9} {loc}\n"),
    }
}

fn show_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "none".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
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
