//! `config schema` and `config explain`, which read the JSON Schemas the config types generate.

use super::LANGUAGE;
use crate::commands::load_args::load_options;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::explain::{Explanation, Held, Values, explain};
use fastgate_workspace::config::form::keys::words::Language;
use fastgate_workspace::config::schema::{self, File};
use fastgate_workspace::config::{Find, load, load_global};
use serde_json::Value;

/// The kinds of file with a flag of their own.
const KINDS: [(&str, File); 6] = [
    ("boundary", File::Boundary),
    ("recipe", File::Recipe),
    ("resource", File::Resource),
    ("rules", File::Rules),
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

fn add_json_fields(mut out: Outcome, value: &impl serde::Serialize) -> Outcome {
    if let Ok(Value::Object(map)) = serde_json::to_value(value) {
        for (k, v) in map {
            out = out.field(&k, v);
        }
    }
    out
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
