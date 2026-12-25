//! `config schema` and `config explain`, which read the JSON Schemas the config types generate.

use super::LANGUAGE;
use crate::commands::load_args::load_options;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::build::join::Place;
use fastgate_workspace::config::explain::{Explanation, Held, Values, explain};
use fastgate_workspace::config::form::keys::words::Language;
use fastgate_workspace::config::schema::{self, File};
use fastgate_workspace::config::view::explain_target::{TargetExplanation, explain_target};
use fastgate_workspace::config::{Find, Loaded, load, load_global};
use serde_json::Value;

/// The kinds of file with a flag of their own.
const KINDS: [(&str, File); 5] = [
    ("boundary", File::Boundary),
    ("recipe", File::Recipe),
    ("resource", File::Resource),
    ("skip", File::Skip),
    ("home", File::Home),
];

pub(super) fn schema(m: &ArgMatches) -> Result<Outcome, Failure> {
    let schema = schema::of(file(m)?);
    Ok(Outcome::new()
        .text(format!("{}\n", pretty(schema)))
        .field("schema", schema))
}

/// The kind of file that the flags name. Without one it is the project's own file.
fn file(m: &ArgMatches) -> Result<File, Failure> {
    let named = KINDS.into_iter().find(|(flag, _)| m.get_flag(flag));
    let language = m.get_one::<String>(LANGUAGE);
    let language = language.and_then(|word| Language::of_word(word));
    match (named, language) {
        (None, None) => Ok(File::Project),
        (Some((_, file)), None) => Ok(file),
        (None, Some(language)) => Ok(File::Language(language)),
        (Some(_), Some(Language::Rust)) => Ok(File::HomeRust),
        (Some(_), Some(language)) => {
            let why = format!("the home has no file for `{}`", language.word());
            let how = "it takes `fastgate config schema --home --language rust` alone";
            Err(Diagnostic::error(&codes::cli::USAGE, why).note(how).into())
        }
    }
}

pub(super) fn explain_key(m: &ArgMatches) -> Result<Outcome, Failure> {
    let first = m.get_one::<String>("first").map_or("", String::as_str);
    let rest = m.get_one::<String>("key").map(String::as_str);
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = load(&options);
    if let Ok(loaded) = &loaded {
        diagnostics.extend(loaded.warnings.iter().cloned());
    }
    let explained = match (&loaded, rest) {
        (Ok(loaded), Some(key)) if loaded.written().is_none() => {
            return explain_for_target(loaded, first, key, diagnostics);
        }
        (Ok(loaded), _) => explain(&key(first, rest), &Values::from(loaded))?,
        (Err(faults), rest) if rest.is_some() || matches!(options.find, Find::File(_)) => {
            diagnostics.extend(faults.iter().cloned());
            return Err(Failure(diagnostics));
        }
        // What a key means is the same without a project, and so are the settings of the computer.
        (Err(_), _) => {
            let home = options.home.as_deref().map(load_global);
            let home = home.and_then(Result::ok);
            let values = home.as_ref().map(Values::from).unwrap_or_default();
            explain(first, &values)?
        }
    };
    let text = explanation_text(&explained);
    let out = Outcome::new().text(text).diagnostics(diagnostics);
    Ok(add_json_fields(out, &explained))
}

/// The key of a check, which may come as two words: `api.unit limit`.
fn key(first: &str, rest: Option<&str>) -> String {
    match rest {
        Some(rest) => format!("{first}.{rest}"),
        None => first.to_owned(),
    }
}

fn explain_for_target(
    loaded: &Loaded,
    target: &str,
    key: &str,
    diagnostics: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    let e = explain_target(loaded, target, key)?;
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
        out.push_str(&format!("  normal: {d}\n"));
    }
    if !e.keys.is_empty() {
        out.push_str(&format!("  keys: {}\n", e.keys.join(", ")));
    }
    if let (Some(env), Some(flag)) = (e.env, e.flag) {
        out.push_str(&format!("  set by: {env}, {flag}\n"));
    }
    if let Some(held) = &e.held {
        out.push_str(&held_text(held));
    }
    out
}

/// The value in force and where it stands, then every other place that says something.
fn held_text(held: &Held) -> String {
    let from = held.from_key.as_ref();
    let from = from.map_or_else(String::new, |key| format!("{key}, "));
    let mut out = format!("value: {}\nsource: {from}{}\n", held.value, held.source);
    for other in &held.others {
        let label = if other.counts { "also" } else { "lost" };
        let (value, key, source) = (&other.value, &other.key, &other.source);
        out.push_str(&format!("  {label}: {value}  {key}, {source}\n"));
    }
    out
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
